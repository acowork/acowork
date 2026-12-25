//! Concrete `DocumentService` implementation backed by `LibraryStore`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::fs;

use crate::error::{DocError, Result};
use crate::path::{validate_dir_id, validate_doc_id, validate_doc_name};
use crate::service::doc_locks::DocLocks;
use crate::service::document::{
    AppendDocumentInput, CreateDocumentInput, CreateFileInput, DocGrep, DocStat, DocumentEdit,
    DocumentService, EditDocumentInput, EditOutcome, EditPreview, UpdateDocumentInput,
};
use crate::service::grep::GrepQuery;
use crate::service::vector_index::{library_id_for_dir, VectorIndex};
use crate::store::library::LibraryStore;
use crate::store::trash::TrashStore;
use crate::types::{
    self, Ace, DocMeta, DocRead, LibraryIndex, TrashEntry, generate_doc_id, generate_trash_id,
};

type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Production `DocumentService` backed by a `LibraryStore`.
pub struct LibraryDocumentService {
    store: LibraryStore,
    trash: TrashStore,
    clock: Clock,
    /// Serializes the read-modify-write window of body mutations per document
    /// (see [`DocLocks`]). Shared by REST and MCP callers because they all
    /// reach the same `Arc<dyn DocumentService>`.
    locks: DocLocks,
    /// Document ceiling, enforced on the *resulting* body. `edit` is the one
    /// mutation whose result size is only knowable here, so the ceiling has to
    /// travel with the service instead of staying at the transport boundary.
    max_doc_size_bytes: usize,
    /// Optional vector index (ADR-081 P2). Embed failures never block writes.
    vectors: Option<Arc<VectorIndex>>,
}

impl LibraryDocumentService {
    pub fn new(store: LibraryStore) -> Self {
        let clock: Clock = Arc::new(Utc::now);
        let trash = TrashStore::new(store.root().to_path_buf());
        Self {
            store,
            trash,
            clock,
            locks: DocLocks::new(),
            max_doc_size_bytes: crate::limit::DEFAULT_MAX_DOC_SIZE_BYTES,
            vectors: None,
        }
    }

    /// Inject a custom clock (used by tests for deterministic timestamps).
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// Set the document ceiling from the loaded [`crate::config::DocConfig`].
    pub fn with_max_doc_size(mut self, max_doc_size_bytes: usize) -> Self {
        self.max_doc_size_bytes = max_doc_size_bytes;
        self
    }

    /// Attach the document embedding index (write-path upsert / invalidate).
    pub fn with_vectors(mut self, vectors: Arc<VectorIndex>) -> Self {
        self.vectors = Some(vectors);
        self
    }

    /// Enqueue a background reindex after a markdown body write.
    fn schedule_vector_upsert(&self, doc_id: String, parent_dir_id: String, body: String, updated_at: String) {
        let Some(vectors) = self.vectors.clone() else {
            return;
        };
        let store = self.store.clone();
        tokio::spawn(async move {
            let library_id = match library_id_for_dir(&store, &parent_dir_id).await {
                Ok(id) => id,
                Err(e) => {
                    tracing::warn!(error = %e, doc_id = %doc_id, "vector upsert: library resolve failed");
                    return;
                }
            };
            vectors.enqueue_upsert(doc_id, library_id, body, updated_at);
        });
    }

    fn schedule_vector_invalidate(&self, doc_id: &str) {
        if let Some(vectors) = &self.vectors {
            vectors.invalidate(doc_id);
        }
    }

    fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    /// Write a `.md` file with the given content (UTF-8).
    async fn write_content(&self, path: &Path, content: &str) -> Result<()> {
        self.write_bytes(path, content.as_bytes()).await
    }

    /// Run a [`DocumentEdit`] against `body`, the shared matcher doing the
    /// work. Kept here (not in the trait methods) so the rejection is mapped to
    /// `DocError` in exactly one place for both the commit and the preview.
    fn splice(
        &self,
        body: &str,
        edit: &DocumentEdit,
    ) -> Result<acowork_core::textedit::EditOutcome> {
        acowork_core::textedit::apply(
            body,
            acowork_core::textedit::TextEdit {
                old: &edit.old_string,
                new: &edit.new_string,
                replace_all: edit.replace_all,
            },
        )
        .map_err(|error| DocError::EditRejected {
            reason: error.message(),
        })
    }

    /// Write raw bytes atomically: temp file in the same directory, then
    /// rename onto the target.
    ///
    /// `fs::write` truncates first, so a crash or power loss mid-write leaves a
    /// half-written body — with the library index still advertising the old
    /// version. A targeted `edit` turns "small frequent writes" into the normal
    /// path, which multiplies that window, so the body gets the same
    /// temp+rename treatment the index (`store::atomic`) and `doc_move`'s
    /// publish already use. Same-directory temp keeps the rename on one
    /// filesystem (a cross-device rename is not atomic).
    ///
    /// The suffix is unique per call rather than per document: an imported
    /// file's write-back (`save_file`) is not serialized by [`DocLocks`], so two
    /// concurrent writers must not share a temp name either.
    async fn write_bytes(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).await?;
        }
        let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let tmp = path.with_file_name(tmp_name);
        fs::write(&tmp, bytes).await?;
        if let Err(e) = fs::rename(&tmp, path).await {
            // Do not leave the temp behind: an orphan in the library directory
            // would sit next to the real file forever.
            let _ = fs::remove_file(&tmp).await;
            return Err(DocError::Io(e));
        }
        Ok(())
    }

    /// Resolve a `doc_id` → `(parent_dir_id, absolute_path, DocMeta)`.
    async fn locate(&self, doc_id: &str) -> Result<(String, PathBuf, DocMeta, LibraryIndex)> {
        validate_doc_id(doc_id)?;
        let (parent_dir_id, idx) = self.store.locate_doc(doc_id).await?;
        let entry = idx
            .files
            .iter()
            .find(|f| f.doc_id == doc_id && !f.deleted)
            .cloned()
            .ok_or_else(|| DocError::DocNotFound(doc_id.to_string()))?;
        let dir_path = self.store.dir_path(&parent_dir_id)?;
        let file_path = dir_path.join(entry.file_name());
        Ok((parent_dir_id, file_path, entry, idx))
    }

    /// Undo a partially applied replace: restore the destination index entry
    /// and drop the recycle-bin slot, so a failed move leaves no trace.
    async fn rollback_replace(
        &self,
        target_idx: &LibraryIndex,
        target_before: Vec<DocMeta>,
        displaced: &Option<(String, Vec<u8>)>,
    ) {
        let mut restored = target_idx.clone();
        restored.files = target_before;
        let _ = self.store.save(&restored).await;
        if let Some((trash_id, _)) = displaced {
            let _ = self.trash.purge(trash_id).await;
        }
    }
}

#[async_trait]
impl DocumentService for LibraryDocumentService {
    async fn read(&self, doc_id: &str) -> Result<DocRead> {
        let (parent_dir_id, file_path, entry, _idx) = self.locate(doc_id).await?;
        // An imported file has no Markdown body — its bytes are served by
        // `GET /docs/{id}/file` (the editor renders a preview instead of a
        // text buffer). Reading them as UTF-8 would just fail.
        // The file's size is part of the metadata, not of the body: an
        // imported PDF has no body to read but does have a size, and the UI's
        // info card shows it for both kinds.
        let file_size_bytes = fs::metadata(&file_path).await.ok().map(|m| m.len());
        let content = if entry.is_file() {
            String::new()
        } else {
            fs::read_to_string(&file_path).await.map_err(DocError::Io)?
        };
        // Path keyed by `dir_id` (see `DocStat::path`): the on-disk relative
        // path, which the MCP layer translates into the human path.
        let path = if parent_dir_id == crate::types::ROOT_DIR_ID {
            entry.file_name()
        } else {
            format!("{}/{}", parent_dir_id, entry.file_name())
        };
        Ok(DocRead {
            meta: DocMeta {
                file_size_bytes,
                ..entry
            },
            content,
            path,
            favorited: false,
        })
    }

    async fn stat(&self, doc_id: &str) -> Result<DocStat> {
        // `locate` resolves the on-disk path but does not read the body —
        // the size comes from the file's metadata, so stat stays O(1) in
        // the document size.
        let (parent_dir_id, file_path, entry, _idx) = self.locate(doc_id).await?;
        // A metadata failure means the index and the filesystem disagree
        // (truncated library / external `rm`). Reporting `0` would tell the
        // caller "empty document" and cancel its version check against a
        // phantom baseline, so surface the error instead — `DocError::Io`
        // already maps to 500 with the path in the message.
        let size_bytes = fs::metadata(&file_path)
            .await
            .map_err(|e| {
                DocError::CorruptIndex(format!(
                    "doc {doc_id} is indexed at {} but unreadable: {e}",
                    file_path.display()
                ))
            })?
            .len();
        let path = if parent_dir_id == crate::types::ROOT_DIR_ID {
            entry.file_name()
        } else {
            format!("{}/{}", parent_dir_id, entry.file_name())
        };
        Ok(DocStat {
            meta: entry,
            path,
            size_bytes,
        })
    }

    async fn create(&self, input: CreateDocumentInput) -> Result<DocMeta> {
        validate_dir_id(&input.parent_dir_id)?;
        validate_doc_name(&input.title)?;
        // Load parent directory's library.json (must exist — subdirs are
        // created via DirectoryService::create first).
        let mut idx = self.store.load(&input.parent_dir_id).await?;
        // Name uniqueness within the directory.
        if idx
            .files
            .iter()
            .any(|f| !f.deleted && f.name == input.title)
        {
            return Err(DocError::NameConflict(input.title));
        }
        let now = self.now();
        let doc_id = generate_doc_id();
        let file_path = self
            .store
            .dir_path(&input.parent_dir_id)?
            .join(format!("{}.md", input.title));
        self.write_content(&file_path, &input.content).await?;
        let mut meta = DocMeta::new(doc_id.clone(), input.title.clone(), input.import, now);
        // Design §9: the creator may always view/edit/manage-ACL its node.
        meta.creator = input.creator.clone();
        idx.files.push(meta.clone());
        self.store.save(&idx).await?;
        self.schedule_vector_upsert(
            meta.doc_id.clone(),
            input.parent_dir_id.clone(),
            input.content.clone(),
            meta.updated_at.to_rfc3339(),
        );
        crate::mqtt_publisher::notify_tree_changed(vec![input.parent_dir_id]);
        Ok(meta)
    }

    async fn create_file(&self, input: CreateFileInput) -> Result<DocMeta> {
        validate_dir_id(&input.parent_dir_id)?;
        validate_doc_name(&input.name)?;
        if types::import_kind(&input.ext).is_none() {
            return Err(DocError::BadRequest(format!(
                "unsupported file type: .{}",
                input.ext
            )));
        }
        let mut idx = self.store.load(&input.parent_dir_id).await?;
        // Same uniqueness rule as a document: one entry per stem in a
        // directory (two files can never share the `{name}` the tree, the
        // rename UI and the trash slot all key off).
        if idx.files.iter().any(|f| !f.deleted && f.name == input.name) {
            return Err(DocError::NameConflict(input.name));
        }
        let now = self.now();
        let mut meta = DocMeta::new(generate_doc_id(), input.name.clone(), None, now);
        meta.ext = Some(input.ext.to_ascii_lowercase());
        meta.creator = input.creator.clone();
        let file_path = self
            .store
            .dir_path(&input.parent_dir_id)?
            .join(meta.file_name());
        // Bytes first, index second: an index entry pointing at a missing
        // file is the one state `stat` reports as corruption.
        self.write_bytes(&file_path, &input.bytes).await?;
        idx.files.push(meta.clone());
        self.store.save(&idx).await?;
        crate::mqtt_publisher::notify_tree_changed(vec![input.parent_dir_id]);
        Ok(meta)
    }

    async fn copy_doc(
        &self,
        doc_id: &str,
        target_dir_id: &str,
        name: &str,
        creator: Option<&str>,
    ) -> Result<DocMeta> {
        validate_dir_id(target_dir_id)?;
        validate_doc_name(name)?;
        let (_source_dir_id, file_path, entry, _idx) = self.locate(doc_id).await?;
        if entry.is_file() {
            // An imported file's bytes are the document: copy them, keep the
            // extension, and go through `create_file` so every uniqueness /
            // index / notify rule stays in one place.
            let ext = entry
                .ext
                .clone()
                .ok_or_else(|| DocError::BadRequest(format!("{} has no extension", entry.name)))?;
            let bytes = fs::read(&file_path).await?;
            self.create_file(CreateFileInput {
                parent_dir_id: target_dir_id.to_string(),
                name: name.to_string(),
                ext,
                bytes,
                creator: creator.map(str::to_string),
            })
            .await
        } else {
            let content = self.read(doc_id).await?.content;
            self.create(CreateDocumentInput {
                parent_dir_id: target_dir_id.to_string(),
                title: name.to_string(),
                content,
                // The copy is a new document: it does not inherit the
                // source's import provenance or its version history.
                import: None,
                creator: creator.map(str::to_string),
            })
            .await
        }
    }

    async fn absolute_path(&self, doc_id: &str) -> Result<PathBuf> {
        let (_parent_dir_id, file_path, _entry, _idx) = self.locate(doc_id).await?;
        Ok(file_path)
    }

    async fn save_file(&self, doc_id: &str, bytes: Vec<u8>) -> Result<DocMeta> {
        let (_parent_dir_id, file_path, mut entry, mut idx) = self.locate(doc_id).await?;
        if !entry.is_file() {
            return Err(DocError::BadRequest(format!(
                "{} is a text document; write it through the versioned update",
                entry.name
            )));
        }
        // Bytes are the whole content: overwrite in place, no temp file — the
        // entry's identity (doc_id, name, ext) does not move.
        self.write_bytes(&file_path, &bytes).await?;
        entry.updated_at = self.now();
        if let Some(slot) = idx.files.iter_mut().find(|f| f.doc_id == doc_id) {
            *slot = entry.clone();
        }
        self.store.save(&idx).await?;
        Ok(entry)
    }

    async fn update(&self, doc_id: &str, input: UpdateDocumentInput) -> Result<DocMeta> {
        // Same critical section as `edit` / `append`: the version check below
        // is read-then-write, so without the lock two writers that both located
        // before either bumped would both pass it.
        let _guard = self.locks.acquire(doc_id).await;
        let (parent_dir_id, file_path, mut entry, mut idx) = self.locate(doc_id).await?;
        if entry.is_file() {
            return Err(DocError::BadRequest(format!(
                "{} is an imported file, not an editable document",
                entry.file_name()
            )));
        }
        let prev_name = entry.name.clone();
        if entry.version != input.base_version {
            return Err(DocError::VersionConflict {
                base_version: input.base_version,
                current_version: entry.version,
            });
        }
        entry.version += 1;
        entry.updated_at = self.now();
        // Optional rename inside the same update: must rename file first
        // so the next write_content goes to the new location.
        if let Some(new_title) = input.title.as_deref() {
            validate_doc_name(new_title)?;
            if new_title != entry.name {
                if idx
                    .files
                    .iter()
                    .any(|f| !f.deleted && f.name == new_title && f.doc_id != doc_id)
                {
                    return Err(DocError::NameConflict(new_title.into()));
                }
                let dir_path = self.store.dir_path(&parent_dir_id)?;
                let new_path = dir_path.join(format!("{}.md", new_title));
                fs::rename(&file_path, &new_path).await?;
                entry.name = new_title.to_string();
            }
        }
        // Write content to (possibly renamed) path.
        let write_path = self
            .store
            .dir_path(&parent_dir_id)?
            .join(format!("{}.md", entry.name));
        self.write_content(&write_path, &input.content).await?;
        // Patch idx in place.
        if let Some(slot) = idx.files.iter_mut().find(|f| f.doc_id == doc_id) {
            *slot = entry.clone();
        }
        self.store.save(&idx).await?;
        self.schedule_vector_upsert(
            doc_id.to_string(),
            parent_dir_id.clone(),
            input.content.clone(),
            entry.updated_at.to_rfc3339(),
        );
        // A title rename inside `update` changes what the tree displays —
        // publish so the Desktop refreshes (same as the dedicated `rename`
        // path). Content-only updates leave the tree untouched.
        if entry.name != prev_name {
            crate::mqtt_publisher::notify_tree_changed(vec![parent_dir_id]);
        }
        Ok(entry)
    }

    async fn append(&self, doc_id: &str, input: AppendDocumentInput) -> Result<DocMeta> {
        // See `edit`: this is a read-modify-write, so it takes the same lock.
        let _guard = self.locks.acquire(doc_id).await;
        let (parent_dir_id, file_path, mut entry, mut idx) = self.locate(doc_id).await?;
        if entry.is_file() {
            return Err(DocError::BadRequest(format!(
                "{} is an imported file, not an editable document",
                entry.file_name()
            )));
        }
        if let Some(base_version) = input.base_version
            && entry.version != base_version
        {
            return Err(DocError::VersionConflict {
                base_version,
                current_version: entry.version,
            });
        }
        // Read-modify-write. The version bump inside this single trait call
        // is what keeps two concurrent appenders from both succeeding on the
        // same base: the second one re-reads under its own `locate`, so an
        // explicit `base_version` is the caller's tool for a hard guarantee.
        let mut content = fs::read_to_string(&file_path).await?;
        content.push_str(&input.content);
        entry.version += 1;
        entry.updated_at = self.now();
        self.write_content(&file_path, &content).await?;
        if let Some(slot) = idx.files.iter_mut().find(|f| f.doc_id == doc_id) {
            *slot = entry.clone();
        }
        self.store.save(&idx).await?;
        self.schedule_vector_upsert(
            doc_id.to_string(),
            parent_dir_id,
            content,
            entry.updated_at.to_rfc3339(),
        );
        // Appending never changes the tree shape (name unchanged), so no
        // `notify_tree_changed` — same rule as a content-only `update`.
        Ok(entry)
    }

    async fn list(&self, dir_id: &str) -> Result<Vec<DocMeta>> {
        validate_dir_id(dir_id)?;
        let idx = self.store.load(dir_id).await?;
        let dir_path = self.store.dir_path(dir_id)?;
        // Fill in each entry's on-disk size while we have the directory path:
        // one `stat` per file, no body read. A stat failure leaves the size
        // unknown (`None`) instead of failing the listing — the index and the
        // filesystem can disagree, and a directory listing is not the place to
        // refuse service over it.
        let mut files: Vec<DocMeta> = Vec::with_capacity(idx.files.len());
        for mut f in idx.files.into_iter().filter(|f| !f.deleted) {
            f.file_size_bytes = fs::metadata(dir_path.join(f.file_name()))
                .await
                .ok()
                .map(|m| m.len());
            files.push(f);
        }
        Ok(files)
    }

    async fn name_taken(&self, dir_id: &str, name: &str) -> Result<bool> {
        validate_dir_id(dir_id)?;
        let idx = self.store.load(dir_id).await?;
        Ok(idx.files.iter().any(|f| !f.deleted && f.name == name))
    }

    async fn edit(&self, doc_id: &str, input: EditDocumentInput) -> Result<EditOutcome> {
        let _guard = self.locks.acquire(doc_id).await;
        let (parent_dir_id, file_path, mut entry, mut idx) = self.locate(doc_id).await?;
        if entry.is_file() {
            return Err(DocError::BadRequest(format!(
                "{} is an imported file, not an editable document",
                entry.file_name()
            )));
        }
        if entry.version != input.base_version {
            return Err(DocError::VersionConflict {
                base_version: input.base_version,
                current_version: entry.version,
            });
        }
        let body = fs::read_to_string(&file_path).await.map_err(DocError::Io)?;
        let outcome = self.splice(&body, &input.edit)?;
        // The ceiling is on the *result*: an edit can grow a document just as
        // `append` can, so checking the payload would leave the door open.
        crate::limit::ensure_document_size(outcome.content.len(), self.max_doc_size_bytes)?;

        entry.version += 1;
        entry.updated_at = self.now();
        self.write_content(&file_path, &outcome.content).await?;
        if let Some(slot) = idx.files.iter_mut().find(|f| f.doc_id == doc_id) {
            *slot = entry.clone();
        }
        self.store.save(&idx).await?;
        self.schedule_vector_upsert(
            doc_id.to_string(),
            parent_dir_id,
            outcome.content.clone(),
            entry.updated_at.to_rfc3339(),
        );
        // A targeted edit never changes the tree shape (name unchanged), so no
        // `notify_tree_changed` — same rule as a content-only `update`.
        Ok(EditOutcome {
            meta: entry,
            replaced: outcome.replaced,
            whitespace_flex: outcome.whitespace_flex,
        })
    }

    async fn grep(
        &self,
        doc_id: &str,
        query: &GrepQuery,
        offset: usize,
        max_matches: usize,
    ) -> Result<DocGrep> {
        let (_parent_dir_id, file_path, entry, _idx) = self.locate(doc_id).await?;
        if entry.is_file() {
            return Err(DocError::BadRequest(format!(
                "{} is an imported file; there is no text body to search",
                entry.file_name()
            )));
        }
        let body = fs::read_to_string(&file_path).await.map_err(DocError::Io)?;
        let outcome = crate::service::grep::grep(&body, query, offset, max_matches)
            .map_err(|e| DocError::BadRequest(e.message()))?;
        Ok(DocGrep {
            meta: entry,
            outcome,
        })
    }

    async fn preview_edit(&self, doc_id: &str, edit: &DocumentEdit) -> Result<EditPreview> {
        // No lock and no version check: this reads and computes only. The
        // proposal it returns is checked against `base_version` when it is
        // eventually applied, so a concurrent writer surfaces there.
        let (_parent_dir_id, file_path, entry, _idx) = self.locate(doc_id).await?;
        if entry.is_file() {
            return Err(DocError::BadRequest(format!(
                "{} is an imported file, not an editable document",
                entry.file_name()
            )));
        }
        let body = fs::read_to_string(&file_path).await.map_err(DocError::Io)?;
        let outcome = self.splice(&body, edit)?;
        crate::limit::ensure_document_size(outcome.content.len(), self.max_doc_size_bytes)?;
        Ok(EditPreview {
            content: outcome.content,
            replaced: outcome.replaced,
            whitespace_flex: outcome.whitespace_flex,
        })
    }

    async fn rename(&self, doc_id: &str, new_title: &str, base_version: u64) -> Result<DocMeta> {
        validate_doc_name(new_title)?;
        let (parent_dir_id, file_path, mut entry, mut idx) = self.locate(doc_id).await?;
        if entry.version != base_version {
            return Err(DocError::VersionConflict {
                base_version,
                current_version: entry.version,
            });
        }
        if entry.name == new_title {
            return Ok(entry); // no-op
        }
        // Uniqueness within the directory.
        if idx.files.iter().any(|f| !f.deleted && f.name == new_title) {
            return Err(DocError::NameConflict(new_title.into()));
        }
        let dir_path = self.store.dir_path(&parent_dir_id)?;
        // Keep the extension: renaming an imported pdf must not turn it
        // into `{new_title}.md`.
        let mut renamed = entry.clone();
        renamed.name = new_title.to_string();
        let new_path = dir_path.join(renamed.file_name());
        fs::rename(&file_path, &new_path).await?;
        entry.name = new_title.to_string();
        entry.updated_at = self.now();
        if let Some(slot) = idx.files.iter_mut().find(|f| f.doc_id == doc_id) {
            *slot = entry.clone();
        }
        self.store.save(&idx).await?;
        crate::mqtt_publisher::notify_tree_changed(vec![parent_dir_id]);
        Ok(entry)
    }

    async fn move_doc(
        &self,
        doc_id: &str,
        target_dir_id: &str,
        new_name: Option<&str>,
        overwrite: bool,
    ) -> Result<DocMeta> {
        validate_dir_id(target_dir_id)?;
        let _guard = self.locks.acquire(doc_id).await;
        let (source_dir_id, file_path, mut entry, mut source_idx) = self.locate(doc_id).await?;
        let name = match new_name {
            Some(n) => {
                validate_doc_name(n)?;
                n.to_string()
            }
            None => entry.name.clone(),
        };
        let same_dir = source_dir_id == target_dir_id;
        if same_dir && name == entry.name {
            return Ok(entry); // no-op
        }
        let mut target_idx = if same_dir {
            source_idx.clone()
        } else {
            if !self.store.index_path(target_dir_id)?.exists() {
                return Err(DocError::DirNotFound(target_dir_id.to_string()));
            }
            self.store.load(target_dir_id).await?
        };
        let target_dir_path = self.store.dir_path(target_dir_id)?;
        let mut dest = entry.clone();
        dest.name = name.clone();
        let new_file_path = target_dir_path.join(dest.file_name());

        // ── Overwrite: take custody of the destination *before* touching it ──
        //
        // The rename below replaces the destination file in place, so the
        // displaced body exists nowhere afterwards. Two things must therefore
        // happen first: it goes to the recycle bin (a replacement stays
        // recoverable), and its bytes are held in memory so the rollback path
        // can put the file back. Doing the destructive part last — as the MCP
        // layer used to, by deleting the destination up front — left the
        // destination deleted and the source unmoved whenever the move itself
        // failed.
        let clash = target_idx
            .files
            .iter()
            .position(|f| !f.deleted && f.name == name && f.doc_id != doc_id);
        let displaced = match clash {
            Some(_) if !overwrite => return Err(DocError::NameConflict(name)),
            Some(pos) => Some(target_idx.files.remove(pos)),
            None => None,
        };
        // The displaced entry matched on `name`, so its file is the file the
        // rename below is about to overwrite.
        let displaced_body = match &displaced {
            Some(meta) => {
                let body = fs::read(&new_file_path).await.map_err(|e| {
                    DocError::CorruptIndex(format!(
                        "cannot replace {}: indexed but unreadable: {e}",
                        new_file_path.display()
                    ))
                })?;
                let slot = TrashEntry {
                    trash_id: generate_trash_id(),
                    doc_id: Some(meta.doc_id.clone()),
                    original_dir_id: target_dir_id.to_string(),
                    original_name: meta.name.clone(),
                    ext: meta.ext.clone(),
                    deleted_at: self.now(),
                    file_size_bytes: body.len() as u64,
                    creator: meta.creator.clone(),
                    acl: meta.acl.clone(),
                };
                self.trash.record_doc(&slot, &body).await?;
                Some((slot.trash_id, body))
            }
            None => None,
        };
        // Snapshot taken after the displaced entry was pulled out, so
        // restoring it puts the destination index back byte-for-byte.
        let target_before = target_idx.files.clone();

        // Step 1: destination index — the document's entry moves (same-dir
        // rename must not leave the stale entry behind).
        target_idx.files.retain(|f| f.doc_id != doc_id);
        entry.name = name;
        entry.updated_at = self.now();
        target_idx.files.push(entry.clone());
        if let Err(e) = self.store.save(&target_idx).await {
            self.rollback_replace(&target_idx, target_before, &displaced_body)
                .await;
            return Err(e);
        }

        // Step 2: the file.
        if let Err(e) = fs::rename(&file_path, &new_file_path).await {
            // The rename is atomic: nothing moved, the displaced file is
            // untouched. Undo the index write and the trash slot.
            self.rollback_replace(&target_idx, target_before, &displaced_body)
                .await;
            return Err(e.into());
        }

        // Step 3: source index (cross-directory only).
        if !same_dir {
            source_idx.files.retain(|f| f.doc_id != doc_id);
            if let Err(e) = self.store.save(&source_idx).await {
                // The source file goes back where it started, but the rename
                // has already replaced the destination body — restore it from
                // the copy taken above.
                let _ = fs::rename(&new_file_path, &file_path).await;
                if let Some((_, body)) = &displaced_body {
                    let _ = self.write_bytes(&new_file_path, body).await;
                }
                self.rollback_replace(&target_idx, target_before, &displaced_body)
                    .await;
                return Err(e);
            }
        }
        // Vector index: overwrite victim is gone from the live tree — drop
        // its chunks. The moved doc keeps its id but may have a new library;
        // re-queue with the body at the destination.
        if let Some(meta) = &displaced {
            self.schedule_vector_invalidate(&meta.doc_id);
        }
        if !entry.is_file()
            && let Ok(body) = fs::read_to_string(&new_file_path).await
        {
            self.schedule_vector_upsert(
                entry.doc_id.clone(),
                target_dir_id.to_string(),
                body,
                entry.updated_at.to_rfc3339(),
            );
        }
        crate::mqtt_publisher::notify_tree_changed(vec![source_dir_id, target_dir_id.to_string()]);
        Ok(entry)
    }

    async fn delete(&self, doc_id: &str) -> Result<()> {
        let _guard = self.locks.acquire(doc_id).await;
        let (parent_dir_id, file_path, mut entry, mut idx) = self.locate(doc_id).await?;
        // Soft delete (design §3.3): record the doc into `.trash/` with a
        // `TrashEntry` sidecar, drop the original file, and mark the
        // `library.json` entry deleted. The recycle-bin service (PR-2)
        // lists / restores / expires these slots.
        let content = fs::read(&file_path).await?;
        let now = self.now();
        let trash_entry = TrashEntry {
            trash_id: generate_trash_id(),
            doc_id: Some(doc_id.to_string()),
            original_dir_id: parent_dir_id.clone(),
            original_name: entry.name.clone(),
            ext: entry.ext.clone(),
            deleted_at: now,
            file_size_bytes: content.len() as u64,
            // Snapshot the node's ACL ownership so a delete→restore
            // round-trip does not silently strip creator / private ACL
            // (design §9).
            creator: entry.creator.clone(),
            acl: entry.acl.clone(),
        };
        self.trash.record_doc(&trash_entry, &content).await?;
        let _ = fs::remove_file(&file_path).await;
        entry.deleted = true;
        entry.updated_at = now;
        if let Some(slot) = idx.files.iter_mut().find(|f| f.doc_id == doc_id) {
            *slot = entry;
        }
        self.store.save(&idx).await?;
        self.schedule_vector_invalidate(doc_id);
        crate::mqtt_publisher::notify_tree_changed(vec![parent_dir_id]);
        Ok(())
    }

    async fn path_of(&self, doc_id: &str) -> Result<String> {
        let (parent_dir_id, _file_path, entry, _idx) = self.locate(doc_id).await?;
        Ok(if parent_dir_id == crate::types::ROOT_DIR_ID {
            entry.file_name()
        } else {
            format!("{}/{}", parent_dir_id, entry.file_name())
        })
    }

    async fn set_restored_acl(&self, doc_id: &str, acl: Option<Vec<Ace>>) -> Result<()> {
        // Internal restore-path write: reattach the snapshotted explicit
        // ACL onto the freshly re-created document. Deliberately bypasses
        // the manage gate (the caller already held edit on the target dir).
        let (parent_dir_id, _file_path, mut entry, mut idx) = self.locate(doc_id).await?;
        entry.acl = acl;
        if let Some(slot) = idx.files.iter_mut().find(|f| f.doc_id == doc_id) {
            *slot = entry;
        }
        self.store.save(&idx).await?;
        crate::mqtt_publisher::notify_tree_changed(vec![parent_dir_id]);
        Ok(())
    }
}

// ── Tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::directory::{CreateDirectoryInput, DirectoryService};
    use crate::service::directory_impl::LibraryDirectoryService;
    use chrono::TimeZone;
    use tempfile::TempDir;

    fn fixed_clock() -> Clock {
        Arc::new(|| Utc.with_ymd_and_hms(2026, 9, 8, 12, 0, 0).unwrap())
    }

    async fn setup() -> (
        TempDir,
        Arc<LibraryDocumentService>,
        Arc<LibraryDirectoryService>,
    ) {
        let tmp = TempDir::new().unwrap();
        let store = LibraryStore::new(tmp.path().to_path_buf());
        store.ensure_root().await.unwrap();
        let docs = Arc::new(
            LibraryDocumentService::new(LibraryStore::new(tmp.path().to_path_buf()))
                .with_clock(fixed_clock()),
        );
        let dirs = Arc::new(LibraryDirectoryService::new(LibraryStore::new(
            tmp.path().to_path_buf(),
        )));
        let _ = store;
        (tmp, docs, dirs)
    }

    #[tokio::test]
    async fn create_then_read_roundtrip() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "hello".into(),
                content: "# hi".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        let read = docs.read(&meta.doc_id).await.unwrap();
        assert_eq!(read.meta.name, "hello");
        assert_eq!(read.content, "# hi");
    }

    /// Create a document in the library root and return its meta.
    async fn seed(docs: &LibraryDocumentService, title: &str, content: &str) -> DocMeta {
        docs.create(CreateDocumentInput {
            parent_dir_id: crate::types::ROOT_DIR_ID.into(),
            title: title.into(),
            content: content.into(),
            import: None,
            creator: Some("agent:a".into()),
        })
        .await
        .unwrap()
    }

    fn edit_of(old: &str, new: &str) -> DocumentEdit {
        DocumentEdit {
            old_string: old.into(),
            new_string: new.into(),
            replace_all: false,
        }
    }

    /// A targeted edit touches only the named block: the surrounding bytes are
    /// preserved and the version bumps exactly once.
    #[tokio::test]
    async fn edit_replaces_one_block_and_bumps_once() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = seed(&docs, "spec", "# 标题\n\n旧正文\n\n尾注\n").await;

        let outcome = docs
            .edit(
                &meta.doc_id,
                EditDocumentInput {
                    base_version: meta.version,
                    edit: edit_of("旧正文", "新正文"),
                },
            )
            .await
            .unwrap();

        assert_eq!(outcome.replaced, 1);
        assert_eq!(outcome.meta.version, meta.version + 1);
        let read = docs.read(&meta.doc_id).await.unwrap();
        assert_eq!(read.content, "# 标题\n\n新正文\n\n尾注\n");
        assert_eq!(read.meta.version, meta.version + 1);
    }

    /// The caller never has to hold the rest of the body — the same guarantee
    /// `file_edit` gives on a workspace file.
    #[tokio::test]
    async fn edit_does_not_need_the_whole_body() {
        let (_tmp, docs, _dirs) = setup().await;
        let mut body = String::new();
        for i in 0..500 {
            body.push_str(&format!("line {i}\n"));
        }
        body.push_str("TARGET\n");
        let meta = seed(&docs, "big", &body).await;

        let outcome = docs
            .edit(
                &meta.doc_id,
                EditDocumentInput {
                    base_version: meta.version,
                    edit: edit_of("TARGET", "REPLACED"),
                },
            )
            .await
            .unwrap();
        assert_eq!(outcome.replaced, 1);
        let read = docs.read(&meta.doc_id).await.unwrap();
        assert!(read.content.ends_with("REPLACED\n"));
        assert_eq!(read.content.lines().count(), 501);
    }

    #[tokio::test]
    async fn edit_rejects_a_stale_base_version() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = seed(&docs, "spec", "正文\n").await;
        let err = docs
            .edit(
                &meta.doc_id,
                EditDocumentInput {
                    base_version: meta.version + 7,
                    edit: edit_of("正文", "x"),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, DocError::VersionConflict { base_version, current_version }
                if base_version == meta.version + 7 && current_version == meta.version),
            "got {err:?}"
        );
    }

    /// A missing or ambiguous `old_string` is an error with its own code — the
    /// caller must re-read, never guess. A silent no-op would be worse than a
    /// failure: the caller would believe its change landed.
    #[tokio::test]
    async fn edit_reports_not_found_and_ambiguity() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = seed(&docs, "spec", "A\nsame\nB\nsame\n").await;

        let missing = docs
            .edit(
                &meta.doc_id,
                EditDocumentInput {
                    base_version: meta.version,
                    edit: edit_of("nowhere", "x"),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(missing, DocError::EditRejected { .. }),
            "got {missing:?}"
        );
        assert_eq!(missing.code(), "edit_rejected");

        let ambiguous = docs
            .edit(
                &meta.doc_id,
                EditDocumentInput {
                    base_version: meta.version,
                    edit: edit_of("same", "x"),
                },
            )
            .await
            .unwrap_err();
        let DocError::EditRejected { reason } = &ambiguous else {
            panic!("expected EditRejected, got {ambiguous:?}");
        };
        assert!(reason.contains("matches 2 times"), "{reason}");

        // Nothing was written and the version did not move.
        let read = docs.read(&meta.doc_id).await.unwrap();
        assert_eq!(read.content, "A\nsame\nB\nsame\n");
        assert_eq!(read.meta.version, meta.version);
    }

    /// An edit can grow a document, so the ceiling is checked on the *result* —
    /// the same rule `append` follows, and the reason the service carries the
    /// ceiling instead of leaving it at the transport boundary.
    #[tokio::test]
    async fn edit_checks_the_resulting_size_against_the_ceiling() {
        let tmp = TempDir::new().unwrap();
        let store = LibraryStore::new(tmp.path().to_path_buf());
        store.ensure_root().await.unwrap();
        let docs = LibraryDocumentService::new(store)
            .with_clock(fixed_clock())
            .with_max_doc_size(16);
        let meta = seed(&docs, "small", "0123456789\n").await;

        let err = docs
            .edit(
                &meta.doc_id,
                EditDocumentInput {
                    base_version: meta.version,
                    edit: edit_of("0123456789", &"x".repeat(32)),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, DocError::PayloadTooLarge { .. }),
            "got {err:?}"
        );
        let read = docs.read(&meta.doc_id).await.unwrap();
        assert_eq!(read.content, "0123456789\n", "nothing was written");
    }

    /// An imported file has no Markdown body to edit.
    #[tokio::test]
    async fn edit_refuses_an_imported_file() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create_file(CreateFileInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                name: "report".into(),
                ext: "pdf".into(),
                bytes: b"%PDF-1.4".to_vec(),
                creator: Some("agent:a".into()),
            })
            .await
            .unwrap();
        let err = docs
            .edit(
                &meta.doc_id,
                EditDocumentInput {
                    base_version: meta.version,
                    edit: edit_of("x", "y"),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::BadRequest(_)), "got {err:?}");
    }

    /// `preview_edit` computes the resulting body without committing: the
    /// review flow needs that body as its proposal.
    #[tokio::test]
    async fn preview_edit_computes_without_writing() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = seed(&docs, "spec", "旧\n").await;

        let preview = docs
            .preview_edit(&meta.doc_id, &edit_of("旧", "新"))
            .await
            .unwrap();
        assert_eq!(preview.content, "新\n");
        assert_eq!(preview.replaced, 1);

        let read = docs.read(&meta.doc_id).await.unwrap();
        assert_eq!(read.content, "旧\n", "preview must not write");
        assert_eq!(read.meta.version, meta.version, "preview must not bump");
    }

    /// Regression: N concurrent edits to disjoint blocks of ONE document must
    /// all survive. Without the per-document lock every writer splices into the
    /// same starting body, so the last write silently discards the others while
    /// each call reports success.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_edits_of_one_document_all_apply() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = seed(&docs, "spec", "AAA\nBBB\nCCC\nDDD\nEEE\n").await;

        let mut handles = Vec::new();
        for target in ["AAA", "BBB", "CCC", "DDD", "EEE"] {
            let docs = docs.clone();
            let doc_id = meta.doc_id.clone();
            handles.push(tokio::spawn(async move {
                for _ in 0..5 {
                    let version = docs.stat(&doc_id).await.unwrap().meta.version;
                    match docs
                        .edit(
                            &doc_id,
                            EditDocumentInput {
                                base_version: version,
                                edit: edit_of(target, &format!("{target}_x")),
                            },
                        )
                        .await
                    {
                        Ok(_) => return,
                        Err(DocError::VersionConflict { .. }) => continue,
                        Err(e) => panic!("unexpected error: {e:?}"),
                    }
                }
                panic!("edit of {target} never applied");
            }));
        }
        for h in handles {
            h.await.unwrap();
        }

        let read = docs.read(&meta.doc_id).await.unwrap();
        assert_eq!(read.content, "AAA_x\nBBB_x\nCCC_x\nDDD_x\nEEE_x\n");
        assert_eq!(read.meta.version, meta.version + 5);
    }

    /// Regression for the lock's other two callers: `append` is the same
    /// read-modify-write as `edit`, so N concurrent appenders must all land.
    /// Before the lock every appender read the same body and the last write
    /// won — silently losing every earlier chunk.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_appends_all_land() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = seed(&docs, "log", "start\n").await;

        let mut handles = Vec::new();
        for i in 0..5 {
            let docs = docs.clone();
            let doc_id = meta.doc_id.clone();
            handles.push(tokio::spawn(async move {
                docs.append(
                    &doc_id,
                    AppendDocumentInput {
                        base_version: None,
                        content: format!("chunk{i}\n"),
                    },
                )
                .await
                .unwrap();
            }));
        }
        for h in handles {
            h.await.unwrap();
        }

        let read = docs.read(&meta.doc_id).await.unwrap();
        assert_eq!(read.content.lines().count(), 6, "body: {:?}", read.content);
        for i in 0..5 {
            assert!(
                read.content.contains(&format!("chunk{i}\n")),
                "chunk{i} was lost: {:?}",
                read.content
            );
        }
        assert_eq!(read.meta.version, meta.version + 5);
    }

    /// A concurrent `update` must not interleave with an `edit`: both are
    /// version-guarded, so the loser reports a conflict instead of silently
    /// overwriting the winner's body.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn update_and_edit_serialize_on_one_document() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = seed(&docs, "spec", "AAA\n").await;

        let edits = docs.clone();
        let updates = docs.clone();
        let doc_id = meta.doc_id.clone();
        let edit_task = tokio::spawn(async move {
            edits
                .edit(
                    &doc_id,
                    EditDocumentInput {
                        base_version: 1,
                        edit: edit_of("AAA", "BBB"),
                    },
                )
                .await
        });
        let doc_id = meta.doc_id.clone();
        let update_task = tokio::spawn(async move {
            updates
                .update(
                    &doc_id,
                    UpdateDocumentInput {
                        base_version: 1,
                        title: None,
                        content: "ZZZ\n".into(),
                    },
                )
                .await
        });
        let (edit_result, update_result) = (edit_task.await.unwrap(), update_task.await.unwrap());

        // Exactly one of the two wins; the other sees a version conflict. What
        // must not happen is both succeeding (a lost body) or a lost update
        // sequence.
        let winners = usize::from(edit_result.is_ok()) + usize::from(update_result.is_ok());
        assert_eq!(winners, 1, "exactly one writer may win: {edit_result:?} / {update_result:?}");
        let loser_is_conflict = match (&edit_result, &update_result) {
            (Err(e), _) => matches!(e, DocError::VersionConflict { .. }),
            (_, Err(e)) => matches!(e, DocError::VersionConflict { .. }),
            _ => false,
        };
        assert!(loser_is_conflict, "the loser must be a version conflict");
        assert_eq!(docs.read(&meta.doc_id).await.unwrap().meta.version, 2);
    }

    /// An imported file has no text body: grep refuses it rather than trying to
    /// decode binary bytes as UTF-8.
    #[tokio::test]
    async fn grep_refuses_an_imported_file() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create_file(CreateFileInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                name: "manual".into(),
                ext: "pdf".into(),
                bytes: b"%PDF-1.4 binary".to_vec(),
                creator: Some("agent:a".into()),
            })
            .await
            .unwrap();
        let query = GrepQuery {
            pattern: "PDF".into(),
            regex: false,
            ignore_case: false,
            context: 0,
        };
        let err = docs.grep(&meta.doc_id, &query, 0, 10).await.unwrap_err();
        assert!(matches!(err, DocError::BadRequest(_)), "got {err:?}");
    }

    /// The size is a read-time projection: the listing reports what is on
    /// disk, and the library index keeps `None` so a stale number can never
    /// be served after an out-of-band edit.
    #[tokio::test]
    async fn list_projects_the_on_disk_size_without_persisting_it() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "sized".into(),
                content: "# five".into(), // 6 bytes
                import: None,
                creator: None,
            })
            .await
            .unwrap();

        let listed = docs.list(crate::types::ROOT_DIR_ID).await.unwrap();
        let hit = listed.iter().find(|f| f.doc_id == meta.doc_id).unwrap();
        assert_eq!(hit.file_size_bytes, Some(6), "size comes from the file");

        let read = docs.read(&meta.doc_id).await.unwrap();
        assert_eq!(read.meta.file_size_bytes, Some(6), "read reports it too");

        // The index on disk must not carry the projection.
        let store = docs.store.clone();
        let idx = store.load(crate::types::ROOT_DIR_ID).await.unwrap();
        assert_eq!(idx.files[0].file_size_bytes, None, "index stays clean");
        let raw = tokio::fs::read_to_string(store.index_path(crate::types::ROOT_DIR_ID).unwrap())
            .await
            .unwrap();
        assert!(
            !raw.contains("file_size_bytes"),
            "a projected size must not reach library.json: {raw}"
        );
    }

    #[tokio::test]
    async fn create_rejects_duplicate_name() {
        let (_tmp, docs, _dirs) = setup().await;
        docs.create(CreateDocumentInput {
            parent_dir_id: crate::types::ROOT_DIR_ID.into(),
            title: "dup".into(),
            content: "x".into(),
            import: None,
            creator: None,
        })
        .await
        .unwrap();
        let err = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "dup".into(),
                content: "y".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::NameConflict(_)));
    }

    #[tokio::test]
    async fn create_rejects_reserved_name() {
        let (_tmp, docs, _dirs) = setup().await;
        let err = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: ".hidden".into(),
                content: "x".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::ReservedName(_)));
    }

    #[tokio::test]
    async fn update_increments_version_and_succeeds_on_match() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "v".into(),
                content: "v1".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        assert_eq!(meta.version, 1);
        let updated = docs
            .update(
                &meta.doc_id,
                UpdateDocumentInput {
                    base_version: 1,
                    title: None,
                    content: "v2".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.version, 2);
        let read = docs.read(&meta.doc_id).await.unwrap();
        assert_eq!(read.content, "v2");
    }

    #[tokio::test]
    async fn update_with_title_renames_file_and_meta() {
        let (tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "old".into(),
                content: "v1".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        let updated = docs
            .update(
                &meta.doc_id,
                UpdateDocumentInput {
                    base_version: 1,
                    title: Some("new".into()),
                    content: "v2".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.name, "new");
        // The file on disk is renamed too (this path feeds the tree's
        // displayed name — a missed notify would desync the sidebar).
        assert!(tmp.path().join("new.md").exists());
        assert!(!tmp.path().join("old.md").exists());
    }

    #[tokio::test]
    async fn update_returns_version_conflict_on_stale_base() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "v".into(),
                content: "v1".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        docs.update(
            &meta.doc_id,
            UpdateDocumentInput {
                base_version: 1,
                title: None,
                content: "v2".into(),
            },
        )
        .await
        .unwrap();
        let err = docs
            .update(
                &meta.doc_id,
                UpdateDocumentInput {
                    base_version: 1,
                    title: None,
                    content: "v3".into(),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                DocError::VersionConflict {
                    base_version: 1,
                    current_version: 2
                }
            ),
            "got: {err:?}"
        );
    }

    #[tokio::test]
    async fn rename_changes_filename_and_meta() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "old".into(),
                content: "x".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        let renamed = docs.rename(&meta.doc_id, "new", 1).await.unwrap();
        assert_eq!(renamed.name, "new");
        let tmp_path = _tmp.path().to_path_buf();
        assert!(tmp_path.join("new.md").exists());
        assert!(!tmp_path.join("old.md").exists());
    }

    #[tokio::test]
    async fn delete_marks_entry_deleted_and_moves_file_to_trash() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "bye".into(),
                content: "x".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        docs.delete(&meta.doc_id).await.unwrap();
        let root = _tmp.path().to_path_buf();
        assert!(!root.join("bye.md").exists());
        assert!(root.join(".trash").exists());
        assert!(
            std::fs::read_dir(root.join(".trash"))
                .unwrap()
                .next()
                .is_some()
        );
        let probe = LibraryStore::new(root.clone());
        let (_parent, idx) = probe.locate_doc(&meta.doc_id).await.unwrap();
        assert!(
            idx.files
                .iter()
                .any(|f| f.doc_id == meta.doc_id && f.deleted)
        );
    }

    #[tokio::test]
    async fn move_doc_across_dirs_updates_both_indexes() {
        let (_tmp, docs, dirs) = setup().await;
        let sub_meta = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                name: "项目A".into(),
                creator: None,

                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "PRD".into(),
                content: "x".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        let moved = docs
            .move_doc(&meta.doc_id, &sub_meta.dir_id, None, false)
            .await
            .unwrap();
        assert_eq!(moved.name, "PRD");
        let root = _tmp.path().to_path_buf();
        assert!(root.join(&sub_meta.dir_id).join("PRD.md").exists());
        assert!(!root.join("PRD.md").exists());
    }

    #[tokio::test]
    async fn move_doc_overwrite_parks_the_replaced_body_in_the_trash() {
        let (tmp, docs, dirs) = setup().await;
        let sub = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                name: "归档".into(),
                creator: None,

                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let src = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "PRD".into(),
                content: "new body".into(),
                import: None,
                creator: Some("agent-a".into()),
            })
            .await
            .unwrap();
        let dst = docs
            .create(CreateDocumentInput {
                parent_dir_id: sub.dir_id.clone(),
                title: "PRD".into(),
                content: "old body".into(),
                import: None,
                creator: Some("agent-b".into()),
            })
            .await
            .unwrap();

        let moved = docs
            .move_doc(&src.doc_id, &sub.dir_id, None, true)
            .await
            .unwrap();
        assert_eq!(moved.doc_id, src.doc_id);
        // The replaced document is no longer indexed...
        let probe = LibraryStore::new(tmp.path().to_path_buf());
        let (_p, idx) = probe.locate_doc(&src.doc_id).await.unwrap();
        let live: Vec<_> = idx.files.iter().filter(|f| !f.deleted).collect();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].doc_id, src.doc_id);
        // ...but its body is recoverable, not unlinked.
        let trash = TrashStore::new(tmp.path().to_path_buf());
        let entries = trash.list_entries().await.unwrap();
        assert_eq!(entries.len(), 1, "replaced body must land in the trash");
        assert_eq!(entries[0].doc_id.as_deref(), Some(dst.doc_id.as_str()));
        assert_eq!(entries[0].original_name, "PRD");
        let (_, body_path) = trash.find(&entries[0].trash_id).await.unwrap();
        assert_eq!(trash.read_bytes(&body_path).await.unwrap(), b"old body");
        assert_eq!(
            std::fs::read_to_string(tmp.path().join(&sub.dir_id).join("PRD.md")).unwrap(),
            "new body"
        );
    }

    #[tokio::test]
    async fn move_doc_without_overwrite_is_a_name_conflict_and_moves_nothing() {
        let (tmp, docs, dirs) = setup().await;
        let sub = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                name: "归档".into(),
                creator: None,

                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let src = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "PRD".into(),
                content: "a".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        let dst = docs
            .create(CreateDocumentInput {
                parent_dir_id: sub.dir_id.clone(),
                title: "PRD".into(),
                content: "b".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        let err = docs
            .move_doc(&src.doc_id, &sub.dir_id, None, false)
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::NameConflict(n) if n == "PRD"));
        // Nothing was displaced by the refusal.
        assert_eq!(docs.read(&dst.doc_id).await.unwrap().content, "b");
        assert_eq!(docs.read(&src.doc_id).await.unwrap().content, "a");
        let trash = TrashStore::new(tmp.path().to_path_buf());
        assert!(trash.list_entries().await.unwrap().is_empty());
    }

    /// The destination must survive a replace that never lands. The MCP layer
    /// used to delete it up front, which produced exactly the state asserted
    /// against here: destination gone, source unmoved.
    #[tokio::test]
    async fn failed_replace_leaves_the_destination_intact() {
        let (tmp, docs, dirs) = setup().await;
        let sub = dirs
            .create(CreateDirectoryInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                name: "归档".into(),
                creator: None,

                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let src = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "PRD".into(),
                content: "new body".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        let dst = docs
            .create(CreateDocumentInput {
                parent_dir_id: sub.dir_id.clone(),
                title: "PRD".into(),
                content: "old body".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        // Index/filesystem drift: the destination is indexed but its body is
        // gone, so the replace cannot take custody of it.
        std::fs::remove_file(tmp.path().join(&sub.dir_id).join("PRD.md")).unwrap();

        let err = docs
            .move_doc(&src.doc_id, &sub.dir_id, None, true)
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::CorruptIndex(_)), "got {err:?}");
        // Source untouched (still readable, still in the root index)...
        assert_eq!(docs.read(&src.doc_id).await.unwrap().content, "new body");
        // ...and the destination is still the destination.
        let (_p, idx) = LibraryStore::new(tmp.path().to_path_buf())
            .locate_doc(&dst.doc_id)
            .await
            .unwrap();
        assert!(
            idx.files
                .iter()
                .any(|f| f.doc_id == dst.doc_id && !f.deleted)
        );
        assert!(
            TrashStore::new(tmp.path().to_path_buf())
                .list_entries()
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn same_dir_rename_with_overwrite_replaces_in_place() {
        let (tmp, docs, _dirs) = setup().await;
        let src = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "draft".into(),
                content: "new".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        let dst = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "final".into(),
                content: "old".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();

        let renamed = docs
            .move_doc(&src.doc_id, crate::types::ROOT_DIR_ID, Some("final"), true)
            .await
            .unwrap();
        assert_eq!(renamed.name, "final");
        // One live entry named `final`, and it is the source document.
        let (_p, idx) = LibraryStore::new(tmp.path().to_path_buf())
            .locate_doc(&src.doc_id)
            .await
            .unwrap();
        let live: Vec<_> = idx.files.iter().filter(|f| !f.deleted).collect();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].doc_id, src.doc_id);
        assert_eq!(live[0].name, "final");
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("final.md")).unwrap(),
            "new"
        );
        assert!(!tmp.path().join("draft.md").exists());
        // The replaced document is recoverable.
        let entries = TrashStore::new(tmp.path().to_path_buf())
            .list_entries()
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].doc_id.as_deref(), Some(dst.doc_id.as_str()));
    }

    #[tokio::test]
    async fn stat_fails_loudly_when_the_indexed_file_is_missing() {
        let (tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "gone".into(),
                content: "body".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        std::fs::remove_file(tmp.path().join("gone.md")).unwrap();
        // `0` would read as "empty document" and let a caller version-check
        // against a phantom baseline; the disagreement must surface.
        let err = docs.stat(&meta.doc_id).await.unwrap_err();
        assert!(matches!(err, DocError::CorruptIndex(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn move_doc_same_dir_is_noop() {
        let (_tmp, docs, _dirs) = setup().await;
        let meta = docs
            .create(CreateDocumentInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.into(),
                title: "x".into(),
                content: "x".into(),
                import: None,
                creator: None,
            })
            .await
            .unwrap();
        let moved = docs
            .move_doc(&meta.doc_id, crate::types::ROOT_DIR_ID, None, false)
            .await
            .unwrap();
        assert_eq!(moved.doc_id, meta.doc_id);
    }
}
