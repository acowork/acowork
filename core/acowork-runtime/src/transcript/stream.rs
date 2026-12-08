//! The one place that knows two stores are one story (ADR-129 §十).
//!
//! A session's chat is `{sid}/index.jsonl` **followed by** `{sid}.jsonl`:
//! archiving moves the span out of the log, and the index is strictly appended,
//! so every archive happened before anything the log still holds. The two
//! halves never interleave — that is the entire stitching rule. No anchors, no
//! boundary inference, no dedup, and the live session and a re-opened historical
//! one take this exact path.
//!
//! One archive projects to **two** rows — `goal` as a user bubble, `conclusion`
//! as an assistant bubble — so N archives read as N exchanges instead of N
//! assistant notes, and the turn navigator can land on them. This is a *view*:
//! nothing here is persisted, the branch contract files stay the only copy, and
//! a persisted row is never rewritten to look like a user turn.
//!
//! Layering: middleware. It imports the two data models
//! ([`crate::conversation`], [`crate::branch`]) and nothing above them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use crate::branch::contract::ArchiveContract;
use crate::branch::layout::{self, BranchIndexEntry};
use crate::conversation::{self, ConversationEntry, IndexedMessagesPage, PageUnit};
use crate::error::Result;

/// `kind` of a synthesised archive bubble. The frontend draws a card for it;
/// no `context_archive` tool row is consulted for anything.
pub const KIND_BRANCH: &str = "branch";

/// `metadata.branch_phase` — which half of the pair this row is.
pub const PHASE_GOAL: &str = "goal";
pub const PHASE_CONCLUSION: &str = "conclusion";

/// One page of the assembled timeline. Coordinates are **logical rows** over
/// `archive-bubble prefix ++ live log`, which is what keeps the client cursor
/// contract (`next_offset = offset + limit`) intact through an archive.
pub struct TimelinePage {
    pub messages: Vec<(u64, ConversationEntry)>,
    pub offset: u64,
    pub limit: u32,
    pub total: u64,
    /// Rows the archived prefix contributes (`2 × index length`). A client that
    /// needs to tell a bubble from a logged row can compare against it.
    pub archived: u64,
}

impl TimelinePage {
    /// Same meaning as [`IndexedMessagesPage::reaches_log_tail`], over the
    /// assembled coordinates: this window's far edge is the newest row.
    pub fn reaches_log_tail(&self) -> bool {
        self.offset + u64::from(self.limit) >= self.total
    }
}

/// Per-session bubble cache, keyed by the index file's `(len, mtime)`.
///
/// The index is append-only, so `(len, mtime)` changing is exactly "an archive
/// was committed" — no invalidation logic to get wrong, and a re-read costs one
/// `metadata()` per page. `ponytail:` the cache never evicts; a process that
/// opens thousands of distinct sessions pays one entry each. Upgrade path is an
/// LRU keyed the same way, once someone measures it.
type BubbleCache = HashMap<PathBuf, (u64, Option<SystemTime>, Arc<Vec<ConversationEntry>>)>;
static BUBBLES: LazyLock<Mutex<BubbleCache>> = LazyLock::new(Default::default);

fn bubbles(session_dir: &Path) -> Arc<Vec<ConversationEntry>> {
    let index_path = layout::index_path(session_dir);
    let (len, mtime) = match std::fs::metadata(&index_path) {
        Ok(m) => (m.len(), m.modified().ok()),
        Err(_) => (0, None),
    };
    if let Ok(cache) = BUBBLES.lock()
        && let Some((known_len, known_mtime, rows)) = cache.get(&index_path)
        && *known_len == len
        && *known_mtime == mtime
    {
        return Arc::clone(rows);
    }
    let rows = Arc::new(build_bubbles(session_dir));
    if let Ok(mut cache) = BUBBLES.lock() {
        cache.insert(index_path, (len, mtime, Arc::clone(&rows)));
    }
    rows
}

/// Drop one session's cached bubbles. Called when the session closes, so the
/// cache's lifetime is the session's (ADR-129: everything here is per-session).
pub fn forget_session(conversations_dir: &Path, session_id: &str) {
    let index_path = layout::index_path(&layout::session_dir(conversations_dir, session_id));
    if let Ok(mut cache) = BUBBLES.lock() {
        cache.remove(&index_path);
    }
}

fn build_bubbles(session_dir: &Path) -> Vec<ConversationEntry> {
    let mut out = Vec::with_capacity(2 * layout::read_index(session_dir).len());
    for row in layout::read_index(session_dir) {
        let path = session_dir.join(&row.contract);
        let contract = match std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<ArchiveContract>(&text).ok())
        {
            Some(c) => c,
            None => {
                // `layout::recover_orphans` heals a branch that lost its
                // contract; until it runs the row has no bubbles and must not
                // be invented from `brief` (which is a join, not a field).
                tracing::warn!(branch = %row.id, path = %path.display(), "branch contract unreadable; no bubbles");
                continue;
            }
        };
        out.push(bubble(&row, PHASE_GOAL, "user", &contract.goal));
        out.push(bubble(&row, PHASE_CONCLUSION, "assistant", &contract.conclusion));
    }
    out
}

fn bubble(row: &BranchIndexEntry, phase: &str, role: &str, content: &str) -> ConversationEntry {
    ConversationEntry {
        id: format!("{}-{phase}", row.id),
        ts: row.at.clone(),
        role: role.to_string(),
        content: content.to_string(),
        metadata: Some(serde_json::json!({
            "branch_id": row.id,
            "branch_kind": row.kind,
            "branch_phase": phase,
            "branch_quality": row.quality,
            "brief": row.brief,
        })),
        kind: Some(KIND_BRANCH.to_string()),
    }
}

fn slice(rows: &[ConversationEntry], start: u64, end: u64) -> Vec<(u64, ConversationEntry)> {
    rows.get(start as usize..end as usize)
        .unwrap_or(&[])
        .iter()
        .enumerate()
        .map(|(i, e)| (start + i as u64, e.clone()))
        .collect()
}

fn read_log(
    path: &Path,
    offset: u64,
    limit: u32,
    from_tail: bool,
    unit: PageUnit,
) -> Result<IndexedMessagesPage> {
    if !path.exists() {
        return Ok(IndexedMessagesPage { messages: Vec::new(), offset, limit: 0, total: 0 });
    }
    conversation::read_messages_paginated_indexed(path, offset, limit, from_tail, unit)
}

fn log_total(path: &Path) -> u64 {
    read_log(path, 0, 1, false, PageUnit::Rows).map(|p| p.total).unwrap_or(0)
}

/// One page of the session's chat, archives included.
///
/// `offset`/`limit` are the caller's row coordinates. When the whole window
/// lands in the live log this is a straight delegation with the prefix added to
/// the echo; only a window that opens inside the archive prefix is assembled
/// from both sides. The archive side is always cut on a branch boundary (two
/// whole bubbles), so a page can never split a record.
pub fn read_page(
    conversations_dir: &Path,
    session_id: &str,
    offset: u64,
    limit: u32,
    from_tail: bool,
    unit: PageUnit,
) -> Result<TimelinePage> {
    let session_dir = layout::session_dir(conversations_dir, session_id);
    let prefix_rows = bubbles(&session_dir);
    let prefix = prefix_rows.len() as u64;
    let log_path = layout::live_messages_path(conversations_dir, session_id);

    // Wholly inside the live log: the common case, and the one a long session
    // spends all its paging in.
    if !from_tail && offset >= prefix {
        let page = read_log(&log_path, offset - prefix, limit, false, unit)?;
        return Ok(TimelinePage {
            messages: page.messages.into_iter().map(|(di, e)| (di + prefix, e)).collect(),
            offset,
            limit: page.limit,
            total: page.total + prefix,
            archived: prefix,
        });
    }

    if from_tail {
        let page = read_log(&log_path, 0, limit, true, unit)?;
        if !page.messages.is_empty() || prefix == 0 {
            return Ok(TimelinePage {
                messages: page.messages.into_iter().map(|(di, e)| (di + prefix, e)).collect(),
                offset: page.offset + prefix,
                limit: page.limit,
                total: page.total + prefix,
                archived: prefix,
            });
        }
        // Nothing left in the log — the tail of the chat is the newest archives.
        let start = prefix.saturating_sub(u64::from(limit));
        return Ok(TimelinePage {
            messages: slice(&prefix_rows, start, prefix),
            offset: start,
            limit: (prefix - start) as u32,
            total: prefix,
            archived: prefix,
        });
    }

    // The window opens inside the archive prefix and may run past it.
    let end = (offset + u64::from(limit)).min(prefix);
    let mut messages = slice(&prefix_rows, offset, end);
    let used = end - offset;
    let room = u64::from(limit) - used;
    let mut total = log_total(&log_path) + prefix;
    let mut width = used;
    if room > 0 {
        let page = read_log(&log_path, 0, room as u32, false, unit)?;
        total = page.total + prefix;
        width += u64::from(page.limit);
        messages.extend(page.messages.into_iter().map(|(di, e)| (di + prefix, e)));
    }
    Ok(TimelinePage { messages, offset, limit: width as u32, total, archived: prefix })
}

/// How many rows the archived prefix contributes to this session's timeline
/// (`2 × index length`). Callers that report their own coordinates subtract it
/// so the numbers they emit stay the log's own.
pub fn archived_rows(conversations_dir: &Path, session_id: &str) -> u64 {
    bubbles(&layout::session_dir(conversations_dir, session_id)).len() as u64
}

/// The session's turn sequence over the **assembled** timeline.
///
/// One archive is one turn: its `goal` row opens it and its `conclusion` row
/// closes it, which is exactly what an archived exchange is. Without this the
/// turn navigator sees only what the log still holds, and once a session has
/// archived its first stretch the navigator cannot reach the archives at all —
/// the pair would be rendered but unreachable.
///
/// The archived turns come first because every archive happened before anything
/// the log still holds; the log's own turns are shifted by the prefix and keep
/// their internal shape untouched.
pub fn turn_spans(
    conversations_dir: &Path,
    session_id: &str,
) -> Result<Vec<conversation::TurnSpan>> {
    let session_dir = layout::session_dir(conversations_dir, session_id);
    let prefix = bubbles(&session_dir).len() as u64;
    let log_path = layout::live_messages_path(conversations_dir, session_id);

    let mut spans: Vec<conversation::TurnSpan> = (0..prefix / 2)
        .map(|i| conversation::TurnSpan {
            index: i,
            start: 2 * i,
            end: 2 * i + 2,
        })
        .collect();
    let base = spans.len() as u64;
    for mut span in conversation::turn_spans(&log_path)? {
        span.index += base;
        span.start += prefix;
        span.end += prefix;
        spans.push(span);
    }
    Ok(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_archive(dir: &Path, sid: &str, n: usize) {
        let session_dir = layout::session_dir(dir, sid);
        std::fs::create_dir_all(session_dir.join(layout::BRANCHES_DIR)).unwrap();
        let id = format!("B-{n:05}");
        let rel = format!("{}/{id}.json", layout::BRANCHES_DIR);
        std::fs::write(
            session_dir.join(&rel),
            format!(
                r#"{{"goal":"goal{n}","conclusion":"conclusion{n}","evidence":[],"quality":"structured"}}"#
            ),
        )
        .unwrap();
        layout::append_index_batch(
            &session_dir,
            &[BranchIndexEntry {
                id,
                kind: layout::BranchKind::Archive,
                brief: format!("goal{n} → conclusion{n}"),
                quality: crate::branch::contract::Quality::Structured,
                messages: 4,
                tokens: 10,
                contract: rel,
                detail: String::new(),
                raw: String::new(),
                at: format!("2026-01-0{n}T00:00:00Z"),
            }],
        )
        .unwrap();
    }

    fn seed(dir: &Path, sid: &str, log_lines: &[&str], archives: usize) {
        let session_dir = layout::session_dir(dir, sid);
        std::fs::create_dir_all(session_dir.join(layout::BRANCHES_DIR)).unwrap();
        if !log_lines.is_empty() {
            std::fs::write(layout::live_messages_path(dir, sid), log_lines.join("\n") + "\n").unwrap();
        }
        for n in 1..=archives {
            add_archive(dir, sid, n);
        }
    }

    fn line(role: &str, content: &str) -> String {
        format!(r#"{{"id":"{content}","ts":"2026-01-01T00:00:00Z","role":"{role}","content":"{content}"}}"#)
    }

    fn dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("acowork-stream-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn the_timeline_is_archives_then_log_and_paging_crosses_the_seam() {
        let dir = dir("seam");
        let sid = "s1";
        let log: Vec<String> = (0..3).map(|i| line(if i % 2 == 0 { "user" } else { "assistant" }, &format!("m{i}"))).collect();
        let log: Vec<&str> = log.iter().map(String::as_str).collect();
        seed(&dir, sid, &log, 2);
        forget_session(&dir, sid);

        let all = read_page(&dir, sid, 0, 100, false, PageUnit::Rows).unwrap();
        assert_eq!(all.total, 7, "2 archives = 4 bubbles, plus 3 log rows");
        assert_eq!(all.archived, 4);
        let shapes: Vec<(&str, String)> =
            all.messages.iter().map(|(_, e)| (e.role.as_str(), e.content.clone())).collect();
        assert_eq!(
            shapes,
            vec![
                ("user", "goal1".to_string()),
                ("assistant", "conclusion1".to_string()),
                ("user", "goal2".to_string()),
                ("assistant", "conclusion2".to_string()),
                ("user", "m0".to_string()),
                ("assistant", "m1".to_string()),
                ("user", "m2".to_string()),
            ],
            "an archive reads as a user/assistant pair, and the log follows it"
        );

        // A page that opens inside the prefix and spills into the log.
        let page = read_page(&dir, sid, 3, 2, false, PageUnit::Rows).unwrap();
        let got: Vec<String> = page.messages.iter().map(|(_, e)| e.content.clone()).collect();
        assert_eq!(got, vec!["conclusion2".to_string(), "m0".to_string()]);
        assert_eq!(page.offset, 3);
        assert_eq!(page.limit, 2, "the echo covers the span actually read");

        // Past the seam: a straight delegation, coordinates still logical.
        let page = read_page(&dir, sid, 5, 10, false, PageUnit::Rows).unwrap();
        assert_eq!(page.messages.len(), 2);
        assert_eq!(page.messages[0].0, 5);
        assert_eq!(page.total, 7);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_archive_rewrites_nothing_and_the_next_page_still_lines_up() {
        let dir = dir("append");
        let sid = "s2";
        seed(&dir, sid, &[&line("user", "m0")], 1);
        forget_session(&dir, sid);
        let before = read_page(&dir, sid, 0, 100, false, PageUnit::Rows).unwrap();
        assert_eq!(before.total, 3);

        // A second archive adds two bubbles; the cursor contract still holds.
        add_archive(&dir, sid, 2);
        let after = read_page(&dir, sid, 0, 100, false, PageUnit::Rows).unwrap();
        assert_eq!(after.total, 5);
        assert_eq!(after.messages[0].0, 0);
        assert_eq!(after.messages[4].0, 4);
        assert!(
            after.messages.iter().all(|(_, e)| e.kind.as_deref() == Some(KIND_BRANCH) || e.role == "user"),
            "the log row keeps its own shape; nothing is rewritten"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wholly_archived_session_page_comes_from_the_index() {
        let dir = dir("empty-log");
        let sid = "s3";
        seed(&dir, sid, &[], 1);
        forget_session(&dir, sid);
        let page = read_page(&dir, sid, 0, 100, false, PageUnit::Rows).unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.messages.len(), 2, "the log is gone, the archive is not");
        let page = read_page(&dir, sid, 0, 100, true, PageUnit::Rows).unwrap();
        assert_eq!(page.messages.len(), 2, "a tail read of an emptied log is the newest archive");
        let _ = std::fs::remove_dir_all(&dir);
    }
}