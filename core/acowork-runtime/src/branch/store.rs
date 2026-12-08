//! Branch reads: the catalog row, the contract, the audit span (data model).
//!
//! Writes belong to the archive transaction ([`crate::agent::archive`]); these
//! are the pure reads, kept here so the HTTP layer can serve the chat's archive
//! cards **without** reaching up into business code (data model → middleware →
//! business, dependencies inward only).
//!
//! All of it is disk-only and bounded: a card the user scrolls to costs one
//! index read of the rows it names, never a scan of the session log.

use std::path::Path;

use crate::branch::contract::ArchiveContract;
use crate::branch::layout::{self, BranchIndexEntry, BranchKind, JOBS_DIR};

/// `J-*` branches already on disk but not yet in the catalog, in finish order.
///
/// A job's index row is a deterministic function of its `.result.json`, so this
/// is the same derivation [`layout::recover_orphans`] uses — one derivation,
/// two entry points, no way for them to disagree.
pub fn pending_jobs(session_dir: &Path, index: &[BranchIndexEntry]) -> Vec<BranchIndexEntry> {
    let dir = session_dir.join(JOBS_DIR);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let stem = name.strip_suffix(".result.json")?.to_string();
            layout::is_branch_id(&stem).then_some(stem)
        })
        .collect();
    // Ids are allocated in finish order, so sorting by id *is* sorting by time.
    ids.sort();
    ids.dedup();

    ids.into_iter()
        .filter(|id| !index.iter().any(|e| &e.id == id))
        .filter_map(|id| {
            let contract_rel = format!("{JOBS_DIR}/{id}.result.json");
            let text = std::fs::read_to_string(session_dir.join(&contract_rel)).ok()?;
            let contract: ArchiveContract = serde_json::from_str(&text).ok()?;
            Some(BranchIndexEntry {
                brief: contract.brief().ok()?,
                quality: contract.quality,
                tokens: crate::token::count_text(&contract.render_detail()) as u64,
                messages: 0,
                contract: contract_rel,
                detail: format!("{JOBS_DIR}/{id}.result.md"),
                raw: format!("{JOBS_DIR}/{id}.jsonl"),
                at: layout::iso_now(),
                kind: BranchKind::Job,
                id,
            })
        })
        .collect()
}

/// Read one branch's kind and contract, for `context_recall` and the L2 HTTP
/// endpoint.
///
/// **No catalog read.** The contract's path is a function of the id
/// ([`layout::contract_rel_path`]), so opening one card costs one file instead
/// of parsing every index line — the index is the list the model reads, not the
/// address a reader needs.
pub fn read_branch(
    conversations_dir: &Path,
    session_id: &str,
    id: &str,
) -> Option<(crate::branch::layout::BranchKind, ArchiveContract)> {
    let kind = layout::kind_of_id(id)?;
    let session_dir = layout::session_dir(conversations_dir, session_id);
    let text = std::fs::read_to_string(session_dir.join(layout::contract_rel_path(kind, id))).ok()?;
    let contract = serde_json::from_str(&text).ok()?;
    Some((kind, contract))
}

/// The audit copy of a branch's span (`branches/B-*.jsonl`), for the L3 view.
/// Returns `(bytes, eof)` — `eof == false` means there is more to page through.
pub fn read_raw(
    conversations_dir: &Path,
    session_id: &str,
    id: &str,
    offset: usize,
    limit: usize,
) -> Option<(Vec<String>, bool)> {
    if !layout::is_branch_id(id) {
        return None;
    }
    let session_dir = layout::session_dir(conversations_dir, session_id);
    let kind = layout::kind_of_id(id)?;
    let path = session_dir.join(format!("{}/{id}.jsonl", kind.dir()));
    let text = std::fs::read_to_string(path).ok()?;
    // Rows are handed back verbatim: the L3 view is "the original", so
    // re-serialising it through a struct would be a chance to lose a field.
    let rows: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();
    let eof = offset + limit >= rows.len();
    Some((rows.into_iter().skip(offset).take(limit).collect(), eof))
}

