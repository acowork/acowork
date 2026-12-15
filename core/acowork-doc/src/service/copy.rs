//! Copy helpers (design §4 follow-up): "复制到…" for a document, a file or a
//! whole folder.
//!
//! Why a free function instead of a method: a folder copy needs **both**
//! services (create a directory, then copy every entry into it, recursively),
//! and neither `DirectoryService` nor `DocumentService` owns the other. The
//! API layer holds both handles and composes them here, so the rule
//! "business logic does not live in a handler" still holds while the traits
//! stay single-purpose.
//!
//! Semantics, all deliberate:
//! - the copy is a **new** node (`doc_id` / `dir_id` freshly generated,
//!   version 1), owned by the caller;
//! - **no ACL is inherited** — the copy belongs where it was put, and
//!   inherits that node's ACL like any freshly created entry. Copying a
//!   private document into a public library must not drag the privacy along;
//! - **no trash, no history**: unlike a move, nothing is deleted from the
//!   source, so there is nothing to keep recoverable.

use crate::error::Result;
use crate::service::directory::{CreateDirectoryInput, DirectoryService};
use crate::service::document::DocumentService;
use crate::types::{DirMeta, TreeNode};

/// How many `… 2`, `… 3` candidates are tried before giving up. The caller
/// asks for one copy at a time, so reaching this means a library holds 99
/// same-named copies — the tail is a formality, not a bound anyone hits.
const MAX_SUFFIX: usize = 99;

/// `desired` made free in `dir_id`: itself, else `"{desired} 2"`,
/// `"{desired} 3"`, …
///
/// Both files and sub-directories count as taken: a document and a folder
/// with the same name are legal on disk but read as one ambiguous row in the
/// tree, so this never creates that pair.
///
/// The *word* in the name (`"纪要 副本"`) is the caller's — it comes from the
/// request, because it is data the user reads in the tree and the server has
/// no locale. This function only resolves the numeric tail.
pub async fn free_name(dirs: &dyn DirectoryService, dir_id: &str, desired: &str) -> Result<String> {
    let tree = dirs.list_tree(dir_id).await?;
    Ok(free_name_in(&tree, desired))
}

/// Pure half of [`free_name`] — the caller already has the tree.
pub fn free_name_in(tree: &TreeNode, desired: &str) -> String {
    let taken = |name: &str| {
        tree.files.iter().any(|f| f.name == name) || tree.dirs.iter().any(|d| d.name == name)
    };
    if !taken(desired) {
        return desired.to_string();
    }
    for n in 2..=MAX_SUFFIX {
        let candidate = format!("{desired} {n}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    // Degrade instead of failing: a numeric tail nobody can read is still a
    // copy the user asked for, and `create` rejects a duplicate anyway.
    format!("{desired} {}", MAX_SUFFIX + 1)
}

/// Copy `source` (a directory tree) under `target_parent_dir_id`.
///
/// The copy is named `"{source name} {suffix}"` (numerically tailed if that is
/// taken). Descendants keep their names — they land in fresh directories,
/// where nothing can clash.
///
/// The recursion is depth-first and sequential: a library folder is tens of
/// entries, the work is local disk IO, and a concurrent fan-out would need
/// per-directory locking to stay consistent for no measurable gain.
pub async fn copy_dir_tree(
    dirs: &dyn DirectoryService,
    docs: &dyn DocumentService,
    source: &str,
    target_parent_dir_id: &str,
    suffix: &str,
    creator: Option<&str>,
) -> Result<DirMeta> {
    // A copy of a personal home would be a second directory carrying the
    // same owner's ACL — the platform's "one home per account" invariant
    // would hold only by luck. Refused at the source, for every caller.
    if dirs.read(source).await?.kind.is_platform() {
        return Err(crate::error::DocError::Forbidden(Some(
            "a platform-owned user-docs node cannot be copied".into(),
        )));
    }
    let tree = dirs.list_tree(source).await?;
    let desired = format!("{} {suffix}", tree.name);
    let copy_name = free_name_in(&dirs.list_tree(target_parent_dir_id).await?, &desired);
    let created = dirs
        .create(CreateDirectoryInput {
            parent_dir_id: target_parent_dir_id.to_string(),
            name: copy_name,
            creator: creator.map(str::to_string),
            // icon / description are library-only and a copy is never a
            // library (the root is refused as a target), so both stay empty.
            icon: None,
            description: None,
        })
        .await?;
    for dir in tree.dirs {
        Box::pin(copy_dir_tree(
            dirs,
            docs,
            &dir.dir_id,
            &created.dir_id,
            suffix,
            creator,
        ))
        .await?;
    }
    for file in tree.files {
        docs.copy_doc(&file.doc_id, &created.dir_id, &file.name, creator)
            .await?;
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{DirMeta, DocMeta};
    use chrono::Utc;

    fn tree(files: &[&str], dirs: &[&str]) -> TreeNode {
        let now = Utc::now();
        TreeNode {
            dir_id: "d".into(),
            name: "d".into(),
            path: "d".into(),
            files: files
                .iter()
                .map(|n| DocMeta::new("doc-x".into(), (*n).to_string(), None, now))
                .collect(),
            dirs: dirs
                .iter()
                .map(|n| DirMeta::new("dir-x".into(), (*n).to_string(), now, None))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn free_name_keeps_a_clean_name() {
        assert_eq!(free_name_in(&tree(&["A"], &[]), "B"), "B");
    }

    #[test]
    fn free_name_tails_when_a_file_or_a_folder_holds_the_name() {
        assert_eq!(free_name_in(&tree(&["A 副本"], &[]), "A 副本"), "A 副本 2");
        assert_eq!(free_name_in(&tree(&[], &["A 副本"]), "A 副本"), "A 副本 2");
    }

    #[test]
    fn free_name_counts_up() {
        let t = tree(&["A 副本", "A 副本 2"], &[]);
        assert_eq!(free_name_in(&t, "A 副本"), "A 副本 3");
    }
}
