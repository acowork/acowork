//! Session directory layout and the branch index file (data model).
//!
//! Everything here is filesystem truth: where a session's files live, how a
//! branch id is allocated, and how `index.jsonl` is read and appended. No
//! policy, no model calls.
//!
//! ## Layout and its two shapes
//!
//! Legacy sessions are one flat file per session (`conversations/{sid}.jsonl`).
//! The branch layout puts the same bytes under `conversations/{sid}/` with a
//! numbered live segment. Both are readable — [`live_messages_path`] is the only
//! place that decides which shape a session is in, so readers never re-derive
//! it (design §2.4: the shim must cover read, count, restore, export, search).

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// File holding one line per branch, append-only, never deleted.
pub const INDEX_FILE: &str = "index.jsonl";
/// Sub-directory of archived conversation spans.
pub const BRANCHES_DIR: &str = "branches";
/// Sub-directory of subagent job artifacts.
pub const JOBS_DIR: &str = "jobs";
/// Prefix of the numbered live segments.
pub const SEGMENT_PREFIX: &str = "seg-";

/// How many index lines the projection shows by default (design §7.2).
pub const DEFAULT_INDEX_WINDOW: usize = 50;
/// Bounds of `index_window_size` (session-level setting).
pub const MIN_INDEX_WINDOW: usize = 10;
pub const MAX_INDEX_WINDOW: usize = 300;

/// Which production a branch records. Both render identically in the index;
/// they differ only in where their detail came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BranchKind {
    /// An archived stretch of this conversation: detail is a generated summary.
    Archive,
    /// A subagent job: detail is the result text itself, never summarized.
    Job,
}

impl BranchKind {
    /// `B` / `J` — the id prefix.
    pub fn prefix(self) -> char {
        match self {
            BranchKind::Archive => 'B',
            BranchKind::Job => 'J',
        }
    }

    /// Directory holding this kind's artifacts, relative to the session dir.
    pub fn dir(self) -> &'static str {
        match self {
            BranchKind::Archive => BRANCHES_DIR,
            BranchKind::Job => JOBS_DIR,
        }
    }
}

/// One line of `index.jsonl` — the branch catalog row.
///
/// Deliberately flat and short: a 10 000-branch session is a 4 MB file, and its
/// 50-line window is ~4.4 K tokens (design §10). `brief` is the payload the
/// model reads instead of the detail; `intents` is the audit trail that lets the
/// ADR-061 §13.2 revision ("every user message stays *traceable*") be enforced
/// without keeping the words in the trunk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BranchIndexEntry {
    /// `B-00007` / `J-00003`; zero-padded, monotonic per kind.
    pub id: String,
    pub kind: BranchKind,
    /// One sentence (≤[`crate::branch::projection::MAX_BRIEF_CHARS`] chars) that
    /// answers a follow-up on its own: conclusion, values, paths, open items.
    pub brief: String,
    /// Every user message removed by this branch, verbatim, in order.
    #[serde(default)]
    pub intents: Vec<String>,
    /// Messages the branch holds (audit count, also the verify key on commit).
    #[serde(default)]
    pub messages: usize,
    /// Estimated tokens of the archived span.
    #[serde(default)]
    pub tokens: u64,
    /// Detail path relative to the session dir (`branches/B-00007.detail.md`).
    pub detail: String,
    /// Raw message path relative to the session dir.
    pub raw: String,
    /// ISO-8601 creation time.
    pub at: String,
}

impl BranchIndexEntry {
    /// Absolute path of this branch's detail file.
    pub fn detail_path(&self, session_dir: &Path) -> PathBuf {
        session_dir.join(&self.detail)
    }

    /// Absolute path of this branch's raw message file.
    pub fn raw_path(&self, session_dir: &Path) -> PathBuf {
        session_dir.join(&self.raw)
    }
}

/// `{conversations_dir}/{session_id}` — the branch layout root.
pub fn session_dir(conversations_dir: &Path, session_id: &str) -> PathBuf {
    conversations_dir.join(session_id)
}

/// `{session_dir}/index.jsonl`.
pub fn index_path(session_dir: &Path) -> PathBuf {
    session_dir.join(INDEX_FILE)
}

/// `seg-00007.jsonl` (1-based).
pub fn segment_path(session_dir: &Path, number: u32) -> PathBuf {
    session_dir.join(format!("{SEGMENT_PREFIX}{number:05}.jsonl"))
}

/// The live segment a session appends to: the highest-numbered `seg-*.jsonl`,
/// or `None` when the session has never been migrated to the branch layout.
pub fn active_segment(session_dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(u32, PathBuf)> = None;
    for entry in std::fs::read_dir(session_dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix(SEGMENT_PREFIX) else {
            continue;
        };
        let Some(num) = rest.strip_suffix(".jsonl") else {
            continue;
        };
        let Ok(n) = num.parse::<u32>() else { continue };
        if best.as_ref().is_none_or(|(b, _)| n > *b) {
            best = Some((n, entry.path()));
        }
    }
    best.map(|(_, p)| p)
}

/// The message log a session actually reads and appends to.
///
/// This is the read shim (design §2.4 step 1): branch layout first, flat
/// legacy file second. Callers must not spell the flat path themselves — that
/// is how a session that has been archived would silently read a stale full
/// log.
pub fn live_messages_path(conversations_dir: &Path, session_id: &str) -> PathBuf {
    let dir = session_dir(conversations_dir, session_id);
    if let Some(seg) = active_segment(&dir) {
        return seg;
    }
    conversations_dir.join(format!("{session_id}.jsonl"))
}

/// Read `index.jsonl`. A missing file is an empty index; a corrupt line is
/// skipped with a warning rather than failing the whole catalog (the trunk must
/// still render).
pub fn read_index(session_dir: &Path) -> Vec<BranchIndexEntry> {
    let path = index_path(session_dir);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<BranchIndexEntry>(line) {
            Ok(entry) => out.push(entry),
            Err(e) => tracing::warn!(
                path = %path.display(),
                error = %e,
                "branch index: skipping unparseable line"
            ),
        }
    }
    out
}

/// Append one index row and fsync. **This is the commit point** of an archive
/// transaction: a branch file on disk without an index row is an orphan that
/// [`recover_orphans`] repairs; an index row without its files never happens,
/// because the files are written and fsynced first (design §2.3).
pub fn append_index(session_dir: &Path, entry: &BranchIndexEntry) -> std::io::Result<()> {
    std::fs::create_dir_all(session_dir)?;
    let path = index_path(session_dir);
    let line = serde_json::to_string(entry)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()
}

/// Next id for `kind`: highest number already in the index + 1.
///
/// Ids are never reused and never renumbered (design §6 invariant 5): a recall
/// by guessed id, and `context_index`'s `at` jump, both depend on it.
pub fn next_id(session_dir: &Path, kind: BranchKind) -> String {
    let prefix = kind.prefix();
    let max = read_index(session_dir)
        .iter()
        .filter_map(|e| e.id.strip_prefix(prefix)?.strip_prefix('-'))
        .filter_map(|n| n.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    format!("{prefix}-{:05}", max + 1)
}

/// Write `bytes` to `path` atomically (tmp file + fsync + rename).
///
/// The rename is what makes a half-written detail file impossible: a reader
/// either sees the previous content or the complete new one.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp-write");
    {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// `B-00007` / `J-00003` — an id this layout could have produced.
pub fn is_branch_id(id: &str) -> bool {
    let Some((prefix, digits)) = id.split_once('-') else {
        return false;
    };
    matches!(prefix, "B" | "J") && digits.len() == 5 && digits.chars().all(|c| c.is_ascii_digit())
}

/// Kind of an id, or `None` when it is not a branch id.
pub fn kind_of_id(id: &str) -> Option<BranchKind> {
    if !is_branch_id(id) {
        return None;
    }
    match id.chars().next()? {
        'B' => Some(BranchKind::Archive),
        'J' => Some(BranchKind::Job),
        _ => None,
    }
}

/// Repair crash leftovers in `session_dir` (design §2.3).
///
/// Two states are possible and both are safe to walk:
///
/// - **Orphan branch files** — a `branches/*.detail.md` or `jobs/*.result.md`
///   with no index row. Content is never deleted: the row is appended, with the
///   brief reconstructed from the detail's first line by rule (no model call).
/// - **Index rows with a missing detail file** — nothing to repair from disk;
///   logged, and the branch stays in the catalog because the projection must
///   keep telling the model that something used to be there.
///
/// Returns the ids it had to index, for the caller's log line.
pub fn recover_orphans(session_dir: &Path) -> Vec<String> {
    let index = read_index(session_dir);
    let mut healed = Vec::new();

    for dir_name in [BRANCHES_DIR, JOBS_DIR] {
        let dir = session_dir.join(dir_name);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut ids: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let stem = name.split('.').next()?.to_string();
                is_branch_id(&stem).then_some(stem)
            })
            .collect();
        ids.sort();
        ids.dedup();

        for id in ids {
            if index.iter().any(|e| e.id == id) {
                continue;
            }
            let Some(kind) = kind_of_id(&id) else {
                continue;
            };
            let detail = match kind {
                BranchKind::Archive => format!("{dir_name}/{id}.detail.md"),
                BranchKind::Job => format!("{dir_name}/{id}.result.md"),
            };
            let raw = format!("{dir_name}/{id}.jsonl");
            // The raw span without its detail is a crash between the two writes:
            // indexing it would put a row in the catalog that `context_recall`
            // cannot serve (and a brief nobody wrote). Leave the bytes alone and
            // say so — the next archive will make a proper branch.
            let detail_text = std::fs::read_to_string(session_dir.join(&detail)).unwrap_or_default();
            if detail_text.trim().is_empty() {
                tracing::warn!(
                    session_dir = %session_dir.display(),
                    branch = %id,
                    raw = %raw,
                    "branch index: raw span without its detail, not indexed"
                );
                continue;
            }
            let brief = crate::branch::recall::brief_from_text(&detail_text);
            let entry = BranchIndexEntry {
                id: id.clone(),
                kind,
                brief,
                // ADR-061 §13.2 revision: the audit trail is rebuilt from the
                // raw span, not dropped. A healed branch that lost its intents
                // would be the one case where "every folded user message is
                // traceable" quietly stops holding.
                intents: human_intents_in(&session_dir.join(&raw)),
                messages: count_lines(&session_dir.join(&raw)),
                tokens: crate::token::count_text(&detail_text) as u64,
                detail,
                raw,
                at: iso_now(),
            };
            match append_index(session_dir, &entry) {
                Ok(()) => {
                    tracing::warn!(
                        session_dir = %session_dir.display(),
                        branch = %id,
                        "branch index: healed orphan branch file"
                    );
                    healed.push(id);
                }
                Err(e) => tracing::warn!(
                    session_dir = %session_dir.display(),
                    branch = %id,
                    error = %e,
                    "branch index: could not heal orphan"
                ),
            }
        }
    }
    healed
}

/// Every human user message in a raw span, verbatim — the audit trail a healed
/// branch reconstructs its `intents` from (ADR-061 §13.2 revision).
///
/// Unparseable lines are skipped: the span is an audit copy, and half a trail is
/// better than an archive that refuses to open.
fn human_intents_in(raw: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(raw) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<crate::conversation::ConversationEntry>(line).ok())
        .filter(crate::branch::boundary::is_human_user)
        .map(|e| e.content.trim().to_string())
        .filter(|c| !c.is_empty())
        .collect()
}

/// Lines in a file (0 when it does not exist).
pub fn count_lines(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|t| t.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

/// Wall-clock ISO-8601 with milliseconds — the same stamp the transcript uses.
pub fn iso_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "acowork-branch-layout-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn ids_are_monotonic_per_kind_and_never_renumbered() {
        let dir = tempdir("ids");
        assert_eq!(next_id(&dir, BranchKind::Archive), "B-00001");
        assert_eq!(next_id(&dir, BranchKind::Job), "J-00001");

        for (id, kind) in [("B-00001", BranchKind::Archive), ("B-00007", BranchKind::Archive)] {
            append_index(
                &dir,
                &BranchIndexEntry {
                    id: id.into(),
                    kind,
                    brief: "x".into(),
                    intents: vec![],
                    messages: 0,
                    tokens: 0,
                    detail: format!("branches/{id}.detail.md"),
                    raw: format!("branches/{id}.jsonl"),
                    at: iso_now(),
                },
            )
            .unwrap();
        }
        assert_eq!(next_id(&dir, BranchKind::Archive), "B-00008");
        // A job branch does not disturb the archive sequence.
        assert_eq!(next_id(&dir, BranchKind::Job), "J-00001");
    }

    #[test]
    fn live_path_falls_back_to_the_flat_file_until_a_segment_exists() {
        let dir = tempdir("shim");
        assert_eq!(
            live_messages_path(&dir, "s1"),
            dir.join("s1.jsonl"),
            "a session that was never archived keeps its flat log"
        );
        let sdir = session_dir(&dir, "s1");
        std::fs::create_dir_all(&sdir).unwrap();
        std::fs::write(segment_path(&sdir, 2), b"").unwrap();
        std::fs::write(segment_path(&sdir, 7), b"").unwrap();
        assert_eq!(
            live_messages_path(&dir, "s1"),
            segment_path(&sdir, 7),
            "the highest-numbered segment is the live one"
        );
    }

    #[test]
    fn an_orphan_branch_file_is_healed_not_deleted() {
        let dir = tempdir("orphan");
        let bdir = dir.join(BRANCHES_DIR);
        std::fs::create_dir_all(&bdir).unwrap();
        std::fs::write(
            bdir.join("B-00003.detail.md"),
            "## 结论\n确定 CAMERA 权限走运行时申请\n\n## 细节\n…",
        )
        .unwrap();
        let user_row = serde_json::json!({
            "id": "m1", "ts": "2026-01-01T00:00:00.000Z",
            "role": "user", "content": "把移动端相机权限配上"
        });
        let answer_row = serde_json::json!({
            "id": "m2", "ts": "2026-01-01T00:00:01.000Z",
            "role": "assistant", "content": "已改 build_mobile.ps1"
        });
        std::fs::write(
            bdir.join("B-00003.jsonl"),
            format!("{user_row}\n{answer_row}\n"),
        )
        .unwrap();

        let healed = recover_orphans(&dir);
        assert_eq!(healed, vec!["B-00003".to_string()]);
        let index = read_index(&dir);
        assert_eq!(index.len(), 1);
        assert_eq!(index[0].messages, 2);
        assert_eq!(
            index[0].intents,
            vec!["把移动端相机权限配上".to_string()],
            "a healed branch keeps the intent trail (ADR-061 §13.2)"
        );
        assert!(index[0].brief.contains("CAMERA"), "brief comes from the detail");
    }

    #[test]
    fn a_raw_span_without_its_detail_is_left_alone() {
        // Crash between the two writes: indexing this would add a catalog row
        // whose detail `context_recall` cannot serve.
        let dir = tempdir("raw_only");
        let bdir = dir.join(BRANCHES_DIR);
        std::fs::create_dir_all(&bdir).unwrap();
        std::fs::write(bdir.join("B-00009.jsonl"), "{}\n").unwrap();

        assert!(recover_orphans(&dir).is_empty());
        assert!(
            read_index(&dir).is_empty(),
            "nothing half-made reaches the catalog"
        );
        assert!(
            bdir.join("B-00009.jsonl").exists(),
            "the bytes stay: recovery never deletes"
        );
    }

    #[test]
    fn a_corrupt_index_line_does_not_take_the_catalog_down() {
        let dir = tempdir("corrupt");
        std::fs::write(
            index_path(&dir),
            "{\"id\":\"B-00001\",\"kind\":\"archive\",\"brief\":\"ok\",\"detail\":\"a\",\"raw\":\"b\",\"at\":\"t\"}\nnot json\n",
        )
        .unwrap();
        assert_eq!(read_index(&dir).len(), 1);
    }
}
/// The trunk anchor recorded by the most recent archive, in bytes.
///
/// The projection row is appended *after* the rows it protects, so the anchor
/// cannot be the row's own file position: it is the byte offset the row carries
/// in `metadata.keep_from_offset`, meaning "the trunk starts here". Reading it
/// back gives restore a start point in a log that also contains every archived
/// row. This is the current ceiling rather than the design's rotated segment —
/// see the ceiling note at the top of [`crate::branch`].
pub fn last_branch_anchor_offset(path: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut anchor = None;
    for line in text.lines() {
        let line = line.trim();
        if !line.contains("\"kind\":\"branch_index\"") {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if let Some(offset) = entry
            .get("metadata")
            .and_then(|m| m.get("keep_from_offset"))
            .and_then(|v| v.as_u64())
        {
            anchor = Some(offset);
        }
    }
    anchor
}

#[cfg(test)]
mod anchor_tests {
    use super::*;

    fn tempdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "acowork-branch-anchor-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_latest_anchor_wins_and_bad_rows_are_skipped() {
        let dir = tempdir("anchor");
        let path = dir.join("s.jsonl");
        std::fs::write(
            &path,
            concat!(
                "{\"id\":\"a\",\"ts\":\"t\",\"role\":\"user\",\"content\":\"q\"}\n",
                "{\"id\":\"b\",\"ts\":\"t\",\"role\":\"system\",\"content\":\"p1\",\"kind\":\"branch_index\",\"metadata\":{\"keep_from_offset\":120}}\n",
                "{\"id\":\"c\",\"ts\":\"t\",\"role\":\"system\",\"content\":\"p2\",\"kind\":\"branch_index\",\"metadata\":{\"keep_from_offset\":480}}\n",
            ),
        )
        .unwrap();
        assert_eq!(last_branch_anchor_offset(&path), Some(480));
        assert_eq!(last_branch_anchor_offset(&dir.join("missing.jsonl")), None);
    }
}
