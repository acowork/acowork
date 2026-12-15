//! Concrete `DirectoryService` implementation backed by `LibraryStore`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::fs;

use crate::error::{DocError, Result};
use crate::path::{
    validate_dir_id, validate_doc_name, validate_library_description, validate_library_icon,
};
use crate::service::directory::{CreateDirectoryInput, DirectoryService, UpdateDirectoryMeta};
use crate::store::library::LibraryStore;
use crate::store::trash::TrashStore;
use crate::types::{
    DirMeta, LibraryIndex, ROOT_DIR_ID, TrashEntry, TreeNode, generate_dir_id, generate_trash_id,
};

type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Safety cap for the ancestor walk: a corrupt `parent` cycle must not hang
/// a request (mirrors `service::acl::MAX_DEPTH`).
const MAX_DEPTH: usize = 64;

pub struct LibraryDirectoryService {
    store: LibraryStore,
    trash: TrashStore,
    clock: Clock,
}

impl LibraryDirectoryService {
    pub fn new(store: LibraryStore) -> Self {
        let clock: Clock = Arc::new(Utc::now);
        let trash = TrashStore::new(store.root().to_path_buf());
        Self {
            store,
            trash,
            clock,
        }
    }

    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    /// List custom icon filenames for a top-level library (`icon-NN.{ext}`).
    pub async fn list_library_icons(&self, dir_id: &str) -> Result<Vec<String>> {
        self.ensure_top_level_library(dir_id).await?;
        self.store.list_library_icons(dir_id).await
    }

    /// Persist a custom icon under a top-level library's `.icon/` folder.
    pub async fn write_library_icon(&self, dir_id: &str, name: &str, bytes: &[u8]) -> Result<()> {
        self.ensure_top_level_library(dir_id).await?;
        self.store.write_library_icon(dir_id, name, bytes).await
    }

    /// Read a custom icon's bytes (and content-type), or `None` if missing.
    pub async fn read_library_icon(
        &self,
        dir_id: &str,
        name: &str,
    ) -> Result<Option<(String, Vec<u8>)>> {
        self.ensure_top_level_library(dir_id).await?;
        self.store.read_library_icon(dir_id, name).await
    }

    /// Icons / description / owner are library-only fields — nested dirs
    /// must not grow an `.icon/` namespace (mirrors `update_meta`).
    async fn ensure_top_level_library(&self, dir_id: &str) -> Result<()> {
        validate_dir_id(dir_id)?;
        if dir_id == ROOT_DIR_ID {
            return Err(DocError::BadRequest(String::from(
                "the root is not a library",
            )));
        }
        let idx = self.store.load(dir_id).await?;
        let parent = idx.parent.as_deref().unwrap_or(ROOT_DIR_ID);
        if parent != ROOT_DIR_ID {
            return Err(DocError::BadRequest(String::from(
                "icons are only valid on top-level libraries",
            )));
        }
        Ok(())
    }

    /// Platform nodes (`LibraryKind::{UserDocs, UserHome}`) are placed, named
    /// and ACL'd by `UserDocsService`; the identity it converges on is
    /// `kind + name`. Renaming, moving, copying or deleting one would break
    /// that identity (and, for a home, every path an app has already bound a
    /// file to), so all four are refused — for admins too. "Who may edit this
    /// tree" and "what this node means" are different questions, and an admin
    /// reorganising the tree is exactly when the second one gets broken by
    /// accident.
    fn refuse_platform_node(&self, kind: crate::types::LibraryKind, op: &str) -> Result<()> {
        if kind.is_platform() {
            return Err(DocError::Forbidden(Some(format!(
                "operation `{op}` is not allowed on a platform-owned user-docs node"
            ))));
        }
        Ok(())
    }
}

#[async_trait]
impl DirectoryService for LibraryDirectoryService {
    async fn create(&self, input: CreateDirectoryInput) -> Result<DirMeta> {
        validate_dir_id(&input.parent_dir_id)?;
        validate_doc_name(&input.name)?;
        if let Some(icon) = input.icon.as_deref() {
            validate_library_icon(icon)?;
        }
        if let Some(description) = input.description.as_deref() {
            validate_library_description(description)?;
        }
        // Icon / description are library-only metadata: a nested directory
        // accepting them would be a second, contradictory meaning for the
        // same fields.
        let is_library = input.parent_dir_id == ROOT_DIR_ID;
        let (icon, description) = if is_library {
            (input.icon.clone(), input.description.clone())
        } else {
            if input.icon.is_some() || input.description.is_some() {
                return Err(DocError::BadRequest(String::from(
                    "icon/description are only valid on top-level libraries",
                )));
            }
            (None, None)
        };
        let mut parent_idx = self.store.load(&input.parent_dir_id).await?;
        if parent_idx
            .dirs
            .iter()
            .any(|d| !d.deleted && d.name == input.name)
        {
            return Err(DocError::NameConflict(input.name));
        }
        let dir_id = generate_dir_id();
        let dir_path = self.store.dir_path(&dir_id)?;
        fs::create_dir_all(&dir_path).await?;
        // Initial empty library.json for the new directory.
        let fresh = LibraryIndex {
            dir_id: dir_id.clone(),
            parent: Some(input.parent_dir_id.clone()),
            files: vec![],
            dirs: vec![],
            schema_version: 1,
            // Design §9: creator lives on the directory's own index.
            creator: input.creator.clone(),
            acl: None,
            icon: icon.clone(),
            description: description.clone(),
            // Platform role is not something `POST /dirs` may choose: the
            // provisioning service stamps it right after creation
            // (`UpdateDirectoryMeta::kind`), so an API caller can never mint
            // a node that claims to be another account's home.
            kind: crate::types::LibraryKind::Standard,
            // Same rule as `kind`: a display label is a provisioning stamp,
            // never something `POST /dirs` may choose.
            display_name: None,
            favorites: Vec::new(),
        };
        self.store.save(&fresh).await?;
        // Patch parent.
        let now = self.now();
        let mut entry = DirMeta::new(
            dir_id.clone(),
            input.name.clone(),
            now,
            // Design §9 display cache mirrored on the parent entry so tree
            // responses carry ACL state without extra per-child loads.
            input.creator.clone(),
        );
        entry.icon = icon;
        entry.description = description;
        parent_idx.dirs.push(entry.clone());
        self.store.save(&parent_idx).await?;
        crate::mqtt_publisher::notify_tree_changed(vec![input.parent_dir_id]);
        Ok(entry)
    }

    async fn read(&self, dir_id: &str) -> Result<DirMeta> {
        validate_dir_id(dir_id)?;
        if dir_id == ROOT_DIR_ID {
            return Ok(DirMeta::new(
                ROOT_DIR_ID.to_string(),
                ROOT_DIR_ID.to_string(),
                self.now(),
                None,
            ));
        }
        // Load the directory's own `library.json` to find its `parent`
        // (avoids reverse-engineering parent from the filesystem path,
        // which breaks under TempDir's random top-level directory name).
        let self_idx = self.store.load(dir_id).await?;
        let parent_id = self_idx
            .parent
            .clone()
            .unwrap_or_else(|| crate::types::ROOT_DIR_ID.to_string());
        let parent_idx = self.store.load(&parent_id).await?;
        parent_idx
            .dirs
            .iter()
            .find(|d| d.dir_id == dir_id && !d.deleted)
            .cloned()
            .ok_or_else(|| DocError::DirNotFound(dir_id.to_string()))
    }

    async fn list_tree(&self, dir_id: &str) -> Result<TreeNode> {
        validate_dir_id(dir_id)?;
        let idx = self.store.load(dir_id).await?;
        // `TreeNode.path` 是对外字段，所以它必须是**人读路径**（root → `""`，
        // 其余 `研发/会议`），而不是这个节点自己的 `dir_id`：内部标识出边界
        // 就是把存储布局变成半个公开契约（R5）。渲染规则只有 `path_of` 一处。
        let path = self.path_of(dir_id).await?;
        // 自己这一层的元数据在**父**目录的索引里，不在自己的（自己的索引只装子项）。
        // 曾经这里在自己的 `dirs` 里找自己，永远找不到，于是 `name` 退化成 `dir_id`
        // —— 一个对外字段长期在吐内部标识。名字与路径同源（祖先链的末段），
        // 所以一次 `path_of` 同时给出两者。
        let name = if dir_id == ROOT_DIR_ID {
            ROOT_DIR_ID.to_string()
        } else {
            // Last segment of the path. `rsplit(..).next()`, not
            // `next_back()`: the latter walks back to the *first* segment and
            // named every nested directory after its library.
            path.rsplit('/').next().unwrap_or(dir_id).to_string()
        };
        Ok(TreeNode {
            dir_id: dir_id.to_string(),
            name,
            path,
            files: idx.files.into_iter().filter(|f| !f.deleted).collect(),
            dirs: idx.dirs.into_iter().filter(|d| !d.deleted).collect(),
            kind: idx.kind,
            total: None,
        })
    }

    async fn move_dir(&self, dir_id: &str, target_parent_dir_id: &str) -> Result<DirMeta> {
        validate_dir_id(dir_id)?;
        validate_dir_id(target_parent_dir_id)?;
        if dir_id == ROOT_DIR_ID {
            return Err(DocError::BadRequest(String::from(
                "cannot move root directory",
            )));
        }
        let mut self_idx = self.store.load(dir_id).await?;
        self.refuse_platform_node(self_idx.kind, "move")?;
        let source_parent_id = self_idx
            .parent
            .clone()
            .unwrap_or_else(|| ROOT_DIR_ID.to_string());
        // A library is a root-level node: moving it demotes it to a plain
        // folder (it would keep icon/description/owner that only top-level
        // nodes may have), and moving *into* the root mints a library with
        // none of those. Both are structure changes this endpoint is not.
        if source_parent_id == ROOT_DIR_ID {
            return Err(DocError::BadRequest(String::from(
                "a library cannot be moved; it is a top-level node",
            )));
        }
        if target_parent_dir_id == ROOT_DIR_ID {
            return Err(DocError::BadRequest(String::from(
                "a folder cannot be moved out to the top level; that is a library",
            )));
        }
        let mut source_idx = self.store.load(&source_parent_id).await?;
        let pos = source_idx
            .dirs
            .iter()
            .position(|d| d.dir_id == dir_id && !d.deleted)
            .ok_or_else(|| DocError::DirNotFound(dir_id.to_string()))?;
        if target_parent_dir_id == source_parent_id {
            return Ok(source_idx.dirs[pos].clone()); // no-op
        }
        if target_parent_dir_id == dir_id {
            return Err(DocError::BadRequest(String::from(
                "cannot move a folder into itself",
            )));
        }
        if !self.store.index_path(target_parent_dir_id)?.exists() {
            return Err(DocError::DirNotFound(target_parent_dir_id.to_string()));
        }
        // Cycle guard: the target may not live inside the moved subtree.
        // Walking **up** from the target is O(depth) and cannot loop forever
        // past `MAX_DEPTH` even if the index is already corrupt.
        let mut cursor = target_parent_dir_id.to_string();
        for _ in 0..MAX_DEPTH {
            if cursor == dir_id {
                return Err(DocError::BadRequest(String::from(
                    "cannot move a folder into its own subtree",
                )));
            }
            if cursor == ROOT_DIR_ID {
                break;
            }
            let idx = self.store.load(&cursor).await?;
            cursor = idx
                .parent
                .clone()
                .unwrap_or_else(|| ROOT_DIR_ID.to_string());
        }
        let mut target_idx = self.store.load(target_parent_dir_id).await?;
        // Same rule as `create`: one entry per name in a directory.
        if target_idx
            .dirs
            .iter()
            .any(|d| !d.deleted && d.name == source_idx.dirs[pos].name)
        {
            return Err(DocError::NameConflict(source_idx.dirs[pos].name.clone()));
        }
        let mut entry = source_idx.dirs.remove(pos);
        entry.updated_at = self.now();
        let updated = entry.clone();
        // Order matters: the folder must exist in exactly one parent list at
        // every point a concurrent read can observe it, so the source is
        // trimmed before the target grows — a brief "missing" is a retry, a
        // brief "in both places" is a duplicate entry in the tree.
        self.store.save(&source_idx).await?;
        target_idx.dirs.push(entry);
        self.store.save(&target_idx).await?;
        self_idx.parent = Some(target_parent_dir_id.to_string());
        self.store.save(&self_idx).await?;
        crate::mqtt_publisher::notify_tree_changed(vec![
            source_parent_id,
            target_parent_dir_id.to_string(),
        ]);
        Ok(updated)
    }

    async fn rename(&self, dir_id: &str, new_name: &str) -> Result<DirMeta> {
        validate_dir_id(dir_id)?;
        validate_doc_name(new_name)?;
        if dir_id == ROOT_DIR_ID {
            return Err(DocError::BadRequest(String::from(
                "cannot rename root directory",
            )));
        }
        self.update_meta(
            dir_id,
            UpdateDirectoryMeta {
                name: Some(new_name.to_string()),
                ..Default::default()
            },
        )
        .await
    }

    async fn update_meta(&self, dir_id: &str, patch: UpdateDirectoryMeta) -> Result<DirMeta> {
        validate_dir_id(dir_id)?;
        if dir_id == ROOT_DIR_ID {
            return Err(DocError::BadRequest(String::from(
                "cannot modify root directory metadata",
            )));
        }
        if let Some(name) = patch.name.as_deref() {
            validate_doc_name(name)?;
        }
        if let Some(Some(icon)) = &patch.icon {
            validate_library_icon(icon)?;
        }
        if let Some(Some(description)) = &patch.description {
            validate_library_description(description)?;
        }
        let mut self_idx = self.store.load(dir_id).await?;
        // A platform node refuses every *structural* edit (rename / move /
        // delete would break "one directory per account / project" and the
        // paths already bound to it). A display label is not structural: it is
        // a provisioning stamp with no reachable HTTP body, and relabelling a
        // project directory when its project is retitled is exactly what the
        // service must be able to do without re-creating the node.
        //
        // Destructured without `..` on purpose: a new patch field must be
        // classified here, or this stops compiling — it can never default to
        // "allowed on a platform node".
        let UpdateDirectoryMeta {
            name,
            icon,
            description,
            owner,
            kind,
            display_name: _,
        } = &patch;
        let structural = name.is_some()
            || icon.is_some()
            || description.is_some()
            || owner.is_some()
            || kind.is_some();
        if structural {
            self.refuse_platform_node(self_idx.kind, "update_meta")?;
        }
        let parent_id = self_idx
            .parent
            .clone()
            .unwrap_or_else(|| ROOT_DIR_ID.to_string());
        // Library-only fields (icon / description / owner) exist on
        // top-level nodes; a nested directory must not grow them.
        if parent_id != ROOT_DIR_ID
            && (patch.icon.is_some() || patch.description.is_some() || patch.owner.is_some())
        {
            return Err(DocError::BadRequest(String::from(
                "icon/description/owner are only valid on top-level libraries",
            )));
        }
        let mut parent_idx = self.store.load(&parent_id).await?;
        let exists = parent_idx
            .dirs
            .iter()
            .any(|d| d.dir_id == dir_id && !d.deleted);
        if !exists {
            return Err(DocError::DirNotFound(dir_id.to_string()));
        }
        if let Some(name) = patch.name.as_deref() {
            let dup = parent_idx
                .dirs
                .iter()
                .any(|d| d.dir_id != dir_id && !d.deleted && d.name == name);
            if dup {
                return Err(DocError::NameConflict(name.into()));
            }
        }
        // Now we can take a mut borrow safely.
        let entry = parent_idx
            .dirs
            .iter_mut()
            .find(|d| d.dir_id == dir_id && !d.deleted)
            .expect("checked exists above");
        let mut changed = false;
        if let Some(name) = patch.name
            && entry.name != name
        {
            entry.name = name;
            changed = true;
        }
        if let Some(icon) = patch.icon
            && entry.icon != icon
        {
            entry.icon = icon.clone();
            self_idx.icon = icon;
            changed = true;
        }
        if let Some(description) = patch.description
            && entry.description != description
        {
            entry.description = description.clone();
            self_idx.description = description;
            changed = true;
        }
        if let Some(display_name) = patch.display_name
            && entry.display_name != display_name
        {
            entry.display_name = display_name.clone();
            self_idx.display_name = display_name;
            changed = true;
        }
        if let Some(owner) = patch.owner
            && entry.creator.as_deref() != Some(owner.as_str())
        {
            entry.creator = Some(owner.clone());
            self_idx.creator = Some(owner);
            changed = true;
        }
        // Platform role: monotone. `Standard → UserHome/UserDocs` is the
        // provisioning stamp; the reverse would orphan a personal home or the
        // user-docs container, so it is refused rather than applied.
        if let Some(kind) = patch.kind
            && entry.kind != kind
        {
            if entry.kind.is_platform() {
                return Err(DocError::BadRequest(String::from(
                    "cannot change the platform role of a user-docs node",
                )));
            }
            entry.kind = kind;
            self_idx.kind = kind;
            changed = true;
        }
        if !changed {
            return Ok(entry.clone());
        }
        entry.updated_at = self.now();
        let updated = entry.clone();
        self.store.save(&parent_idx).await?;
        // The canonical copy of icon / description / creator lives on the
        // node's own index; write both so a later tree read and a later
        // permissions read cannot disagree.
        self.store.save(&self_idx).await?;
        crate::mqtt_publisher::notify_tree_changed(vec![parent_id]);
        Ok(updated)
    }

    async fn delete(&self, dir_id: &str) -> Result<()> {
        validate_dir_id(dir_id)?;
        if dir_id == ROOT_DIR_ID {
            return Err(DocError::BadRequest(String::from(
                "cannot delete root directory",
            )));
        }
        self.refuse_platform_node(self.store.load(dir_id).await?.kind, "delete")?;
        // Two-pass: first gather every (doc_id, dir_id, name) inside the
        // subtree, then record each into `.trash/` with a TrashEntry
        // sidecar (content is copied in), then remove the original file
        // and mark library entries deleted.
        let now = self.now();
        // Parent id for the change event (the tree refresh target).
        let parent_id = self
            .store
            .load(dir_id)
            .await?
            .parent
            .unwrap_or_else(|| ROOT_DIR_ID.to_string());
        let mut stack = vec![dir_id.to_string()];
        let mut to_delete: Vec<(
            String,
            String,
            String,
            Option<String>,
            std::path::PathBuf,
            Option<String>,
            Option<Vec<crate::types::Ace>>,
        )> = vec![];
        while let Some(d) = stack.pop() {
            let idx = self.store.load(&d).await?;
            for f in &idx.files {
                if f.deleted {
                    continue;
                }
                let dir_path = self.store.dir_path(&d)?;
                let file_path = dir_path.join(f.file_name());
                to_delete.push((
                    f.doc_id.clone(),
                    d.clone(),
                    f.name.clone(),
                    f.ext.clone(),
                    file_path,
                    f.creator.clone(),
                    f.acl.clone(),
                ));
            }
            for sub in &idx.dirs {
                if !sub.deleted {
                    stack.push(sub.dir_id.clone());
                }
            }
        }
        for (doc_id, parent_dir_id, name, ext, file_path, creator, acl) in &to_delete {
            if !file_path.exists() {
                continue;
            }
            // Bytes, not text: the subtree may hold imported files
            // (pdf / docx / images) that must survive into the trash.
            match fs::read(file_path).await {
                Ok(content) => {
                    let entry = TrashEntry {
                        trash_id: generate_trash_id(),
                        doc_id: Some(doc_id.clone()),
                        original_dir_id: parent_dir_id.clone(),
                        original_name: name.clone(),
                        ext: ext.clone(),
                        deleted_at: now,
                        file_size_bytes: content.len() as u64,
                        // Snapshot ACL ownership for the delete→restore
                        // round-trip (design §9).
                        creator: creator.clone(),
                        acl: acl.clone(),
                    };
                    let _ = self.trash.record_doc(&entry, &content).await;
                    let _ = fs::remove_file(file_path).await;
                }
                Err(_) => continue,
            }
        }
        let mut stack = vec![dir_id.to_string()];
        while let Some(d) = stack.pop() {
            let mut idx = self.store.load(&d).await?;
            let mut changed = false;
            for f in idx.files.iter_mut() {
                if !f.deleted {
                    f.deleted = true;
                    f.updated_at = self.now();
                    changed = true;
                }
            }
            for sub in idx.dirs.iter_mut() {
                if !sub.deleted {
                    sub.deleted = true;
                    sub.updated_at = self.now();
                    changed = true;
                    stack.push(sub.dir_id.clone());
                }
            }
            if changed {
                self.store.save(&idx).await?;
            }
        }
        // The target's own entry lives in its **parent's** index, which the
        // two passes above never touch (they only walk the subtree beneath
        // it). Without this the directory stays visible in every listing —
        // `list_tree` filters on `deleted` — while the call reports success.
        let mut parent_idx = self.store.load(&parent_id).await?;
        if let Some(entry) = parent_idx
            .dirs
            .iter_mut()
            .find(|d| d.dir_id == dir_id && !d.deleted)
        {
            entry.deleted = true;
            entry.updated_at = now;
            self.store.save(&parent_idx).await?;
        }
        crate::mqtt_publisher::notify_tree_changed(vec![parent_id]);
        Ok(())
    }

    async fn path_of(&self, dir_id: &str) -> Result<String> {
        validate_dir_id(dir_id)?;
        if dir_id == ROOT_DIR_ID {
            return Ok(String::new());
        }
        // A directory's display name lives on its **parent's** `dirs[]` entry
        // (its own `library.json` has `dir_id` + `parent`, no name), so one
        // upward step needs one index load: the parent index answers both
        // "what is this level called" and "what is above it".
        let mut cursor = dir_id.to_string();
        let mut cursor_idx = self.store.load(&cursor).await?;
        let mut parts: Vec<String> = Vec::new();
        let mut depth = 0usize;
        while let Some(parent) = cursor_idx.parent.clone() {
            // A parent that is indexed but absent from disk is corruption,
            // not "this directory does not exist": the caller asked for the
            // path of a live node.
            let parent_idx = self.store.load(&parent).await.map_err(|e| match e {
                DocError::DirNotFound(missing) => DocError::CorruptIndex(format!(
                    "dir {cursor} points at a missing parent {missing}"
                )),
                other => other,
            })?;
            let name = parent_idx
                .dirs
                .iter()
                .find(|d| d.dir_id == cursor && !d.deleted)
                .map(|d| d.name.clone())
                .ok_or_else(|| {
                    DocError::CorruptIndex(format!(
                        "dir {cursor} is not listed under its parent {parent}"
                    ))
                })?;
            parts.push(name);
            cursor = parent;
            cursor_idx = parent_idx;
            depth += 1;
            if depth > MAX_DEPTH {
                return Err(DocError::CorruptIndex(format!(
                    "parent cycle detected above dir {dir_id}"
                )));
            }
        }
        if cursor != ROOT_DIR_ID {
            return Err(DocError::CorruptIndex(format!(
                "dir {dir_id} has no parent chain to the root"
            )));
        }
        parts.reverse();
        Ok(parts.join("/"))
    }
}

// ── Tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::document::{CreateDocumentInput, DocumentService};
    use crate::service::document_impl::LibraryDocumentService;
    use chrono::TimeZone;
    use tempfile::TempDir;

    fn fixed_clock() -> Clock {
        Arc::new(|| Utc.with_ymd_and_hms(2026, 9, 8, 12, 0, 0).unwrap())
    }

    async fn setup() -> (
        TempDir,
        Arc<LibraryDirectoryService>,
        Arc<LibraryDocumentService>,
    ) {
        let tmp = TempDir::new().unwrap();
        let store = LibraryStore::new(tmp.path().to_path_buf());
        store.ensure_root().await.unwrap();
        let dirs = Arc::new(
            LibraryDirectoryService::new(LibraryStore::new(tmp.path().to_path_buf()))
                .with_clock(fixed_clock()),
        );
        let docs = Arc::new(LibraryDocumentService::new(LibraryStore::new(
            tmp.path().to_path_buf(),
        )));
        (tmp, dirs, docs)
    }

    #[tokio::test]
    async fn create_dir_writes_files_and_parents_index() {
        let (tmp, dirs, _docs) = setup().await;
        let meta = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "A".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        assert!(meta.dir_id.starts_with("dir-"));
        let root_idx = LibraryStore::new(tmp.path().to_path_buf())
            .load(ROOT_DIR_ID)
            .await
            .unwrap();
        assert!(root_idx.dirs.iter().any(|d| d.dir_id == meta.dir_id));
        assert!(tmp.path().join(&meta.dir_id).join("library.json").exists());
    }

    #[tokio::test]
    async fn create_dir_rejects_duplicate_name() {
        let (_tmp, dirs, _docs) = setup().await;
        dirs.create(CreateDirectoryInput {
            parent_dir_id: ROOT_DIR_ID.into(),
            name: "dup".into(),
            creator: None,
            icon: None,
            description: None,
        })
        .await
        .unwrap();
        let err = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "dup".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::NameConflict(_)));
    }

    #[tokio::test]
    async fn read_root_and_subdir() {
        let (_tmp, dirs, _docs) = setup().await;
        let root = dirs.read(ROOT_DIR_ID).await.unwrap();
        assert_eq!(root.dir_id, ROOT_DIR_ID);
        let sub = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "x".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let read = dirs.read(&sub.dir_id).await.unwrap();
        assert_eq!(read.name, "x");
    }

    #[tokio::test]
    async fn list_tree_returns_immediate_children() {
        let (_tmp, dirs, docs) = setup().await;
        let sub = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "A".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: ROOT_DIR_ID.into(),
            title: "root-doc".into(),
            content: "x".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: sub.dir_id.clone(),
            title: "sub-doc".into(),
            content: "y".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        let tree = dirs.list_tree(ROOT_DIR_ID).await.unwrap();
        assert_eq!(tree.files.len(), 1);
        assert_eq!(tree.dirs.len(), 1);
        let sub_tree = dirs.list_tree(&sub.dir_id).await.unwrap();
        assert_eq!(sub_tree.files.len(), 1);
        assert_eq!(sub_tree.dirs.len(), 0);
    }

    #[tokio::test]
    async fn rename_dir_updates_parent_index() {
        let (_tmp, dirs, _docs) = setup().await;
        let sub = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "old".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let renamed = dirs.rename(&sub.dir_id, "new").await.unwrap();
        assert_eq!(renamed.name, "new");
        let root_idx = LibraryStore::new(_tmp.path().to_path_buf())
            .load(ROOT_DIR_ID)
            .await
            .unwrap();
        let entry = root_idx
            .dirs
            .iter()
            .find(|d| d.dir_id == sub.dir_id)
            .unwrap();
        assert_eq!(entry.name, "new");
    }

    /// `path_of` walks **up** the parent chain (O(depth)); it must render
    /// names, not ids, at every level.
    #[tokio::test]
    async fn path_of_renders_the_ancestor_names() {
        let (_tmp, dirs, _docs) = setup().await;
        assert_eq!(dirs.path_of(ROOT_DIR_ID).await.unwrap(), "");
        let a = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "研发".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        assert_eq!(dirs.path_of(&a.dir_id).await.unwrap(), "研发");
        let b = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: a.dir_id.clone(),
                name: "会议".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        assert_eq!(dirs.path_of(&b.dir_id).await.unwrap(), "研发/会议");
    }

    /// `TreeNode.path` 是对外字段：必须是祖先名字拼出的路径，而不是节点自己的
    /// `dir_id`（R5）。根节点是 `""`，一层目录是 `研发`。
    #[tokio::test]
    async fn list_tree_renders_the_human_path_of_the_listed_dir() {
        let (_tmp, dirs, _docs) = setup().await;
        let root = dirs.list_tree(ROOT_DIR_ID).await.unwrap();
        assert_eq!(root.path, "");
        let a = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "研发".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let node = dirs.list_tree(&a.dir_id).await.unwrap();
        assert_eq!(node.path, "研发");
        assert_eq!(node.name, "研发");
        assert_ne!(node.path, a.dir_id, "TreeNode.path 泄漏了内部 dir_id");
        // 一层目录的 `name` 是路径**最后一段**，不是第一段——`rsplit(..).next_back()`
        // 写过一次，结果是每个嵌套目录都被叫成它所在的库名。
        let sub = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: a.dir_id.clone(),
                name: "会议".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let nested = dirs.list_tree(&sub.dir_id).await.unwrap();
        assert_eq!(nested.path, "研发/会议");
        assert_eq!(nested.name, "会议");
    }

    /// A directory whose parent chain does not reach the root is a corrupt
    /// index, not a shorter path: rendering `""`+name would silently relocate
    /// it to the root in tool output.
    #[tokio::test]
    async fn path_of_rejects_a_broken_parent_chain() {
        let (tmp, dirs, _docs) = setup().await;
        let a = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "孤儿".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        // Simulate an index whose parent points at a non-existent directory.
        let store = LibraryStore::new(tmp.path().to_path_buf());
        let mut idx = store.load(&a.dir_id).await.unwrap();
        idx.parent = Some("dir-0000000000ff".into());
        store.save(&idx).await.unwrap();

        let err = dirs.path_of(&a.dir_id).await.unwrap_err();
        assert!(matches!(err, DocError::CorruptIndex(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn delete_dir_cascades_into_trash() {
        let (_tmp, dirs, docs) = setup().await;
        let sub = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: "bye".into(),
                creator: None,
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        docs.create(CreateDocumentInput {
            parent_dir_id: sub.dir_id.clone(),
            title: "inside".into(),
            content: "x".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        dirs.delete(&sub.dir_id).await.unwrap();
        assert!(_tmp.path().join(".trash").exists());
        let sub_idx = LibraryStore::new(_tmp.path().to_path_buf())
            .load(&sub.dir_id)
            .await
            .unwrap();
        assert!(sub_idx.files.iter().all(|f| f.deleted));
    }

    #[tokio::test]
    async fn delete_root_rejected() {
        let (_tmp, dirs, _docs) = setup().await;
        let err = dirs.delete(ROOT_DIR_ID).await.unwrap_err();
        assert!(matches!(err, DocError::BadRequest(_)));
    }
}
