//! The archive/job transaction (business layer) — **no model call anywhere**.
//!
//! The model's own tool call *is* the artifact: `context_archive(goal,
//! conclusion, evidence)` hands the index content in as arguments. So this file
//! contains no transcript assembly, no summary prompt, no timeout and no
//! retry — the old side call is gone, and with it the whole class of "the
//! summary lost the point" failures (ADR-129 §5).
//!
//! ## What one archive does, in order
//!
//! 1. Pre-check: the in-memory trunk holds something to archive.
//! 2. Validate the contract. Fails → **nothing on disk changes**.
//! 3. `branches/B-NNNN.json` (the contract, machine-readable) + `.detail.md`
//!    (its render), fsynced.
//! 4. `branches/B-NNNN.jsonl` — the audit copy of the span, taken **from
//!    memory**, never by re-reading the log.
//! 5. **Commit point**: one append holding the not-yet-indexed `J-*` rows (in
//!    finish order) followed by this `B-*` row, one fsync.
//! 6. (the loop) clear memory to `[header] + [projection]` after the round ends
//!    and drop the archived prefix from the live log.
//!
//! ## The log is split, on purpose
//!
//! Archiving means the archived stretch is *moved*, not copied: the trunk is
//! truncated at [`ArchiveOutcome::keep_from_offset`], so `{sid}.jsonl` holds
//! only what is not archived and `branches/` is the single copy of the rest.
//! The audit copy written in step 4 is what the truncation leaves behind.
//!
//! ADR-106 D4/D5 round projection stores `RoundRecord.user/answer` as positions
//! inside the one file, so truncation invalidates every stored position. The
//! writer owns that consequence in one place
//! ([`crate::conversation::ConversationWriter::truncate_front`]): it rebuilds
//! the log index, deletes the `{sid}.jsonl.rounds` side table so the next read
//! rebuilds it from the surviving rows, and clears the compaction offset. That
//! is why truncation is the **last** step of the transaction — everything the
//! other readers share is repaired before the commit returns.

use std::path::{Path, PathBuf};

use crate::branch::contract::{self, ArchiveContract};
use crate::branch::layout::{self, BranchIndexEntry, BranchKind, BRANCHES_DIR, JOBS_DIR};
use crate::branch::store::pending_jobs;
use crate::branch::projection;

/// What an archive needs from the session it runs in.
pub struct ArchiveRequest<'a> {
    /// `{work_dir}/conversations`.
    pub conversations_dir: &'a Path,
    pub session_id: &'a str,
    /// Validated by the tool; validated again here because a second caller
    /// (`write_job`) shares this code path and "the caller checked" is not a
    /// property of this function.
    pub contract: &'a ArchiveContract,
    /// The in-memory trunk, one JSON line per message. The span comes from
    /// memory on purpose (design §5 step 4): re-reading the file would be
    /// O(whole session) for data the loop already holds.
    pub span: &'a [String],
    /// Index rows the projection shows.
    pub window: usize,
}

/// A committed branch plus what the caller needs to finish the job.
#[derive(Debug, Clone)]
pub struct ArchiveOutcome {
    pub entry: BranchIndexEntry,
    /// Byte offset in the live log where the surviving trunk starts — the
    /// archived rows live at `[0, keep_from_offset)` and are dropped from the
    /// log once the loop commits (ADR-129 §5).
    pub keep_from_offset: u64,
    /// The freshly rendered projection (index window + tail note).
    pub projection: String,
    /// Index size after the commit, for the tool's return line.
    pub index_len: usize,
    /// `J-*` rows this archive took into the index (0 for a plain archive).
    pub jobs: usize,
}

/// Why an archive did not happen.
#[derive(Debug, Clone)]
pub enum ArchiveError {
    /// Nothing in the trunk yet.
    NothingToArchive,
    /// The contract breaks the schema — rejected before any write.
    Contract(String),
    /// Disk.
    Io(String),
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArchiveError::NothingToArchive => write!(
                f,
                "现在没有可归档的内容：主干里还没有一段完成的工作。继续做，等这一阶段结束了再归档。"
            ),
            ArchiveError::Contract(e) => write!(f, "归档被拒绝（内容契约）：{e}"),
            ArchiveError::Io(e) => write!(f, "归档写入失败：{e}"),
        }
    }
}

impl std::error::Error for ArchiveError {}

/// Run one archive transaction. Read-only until validation passes.
pub fn perform(req: &ArchiveRequest<'_>) -> Result<ArchiveOutcome, ArchiveError> {
    if req.span.is_empty() {
        return Err(ArchiveError::NothingToArchive);
    }
    // Step 2: reject before touching the disk.
    let brief = req
        .contract
        .brief()
        .map_err(ArchiveError::Contract)?;

    let session_dir = layout::session_dir(req.conversations_dir, req.session_id);
    let index = layout::read_index(&session_dir);
    let id = layout::next_id(&session_dir, BranchKind::Archive);

    // Steps 3 + 4: artifact first, catalog row last. A crash between them
    // leaves an orphan the next open heals ([`layout::recover_orphans`]).
    let contract_rel = format!("{BRANCHES_DIR}/{id}.json");
    let detail_rel = format!("{BRANCHES_DIR}/{id}.detail.md");
    let raw_rel = format!("{BRANCHES_DIR}/{id}.jsonl");
    let contract_json = serde_json::to_vec(req.contract).map_err(|e| ArchiveError::Io(e.to_string()))?;
    layout::write_atomic(&session_dir.join(&contract_rel), &contract_json)
        .map_err(|e| ArchiveError::Io(e.to_string()))?;
    layout::write_atomic(
        &session_dir.join(&detail_rel),
        req.contract.render_detail().as_bytes(),
    )
    .map_err(|e| ArchiveError::Io(e.to_string()))?;
    let mut audit = String::new();
    for line in req.span {
        audit.push_str(line);
        audit.push('\n');
    }
    layout::write_atomic(&session_dir.join(&raw_rel), audit.as_bytes())
        .map_err(|e| ArchiveError::Io(e.to_string()))?;

    let entry = BranchIndexEntry {
        id: id.clone(),
        kind: BranchKind::Archive,
        brief,
        quality: req.contract.quality,
        messages: req.span.len(),
        tokens: crate::token::count_text(&req.contract.render_detail()) as u64,
        contract: contract_rel,
        detail: detail_rel,
        raw: raw_rel,
        at: layout::iso_now(),
    };

    // Step 5: jobs that finished since the last archive enter the index *here*,
    // ahead of this branch, because the index is append-only and its order is
    // the timeline. A job deliberately does not touch the index when it
    // finishes: the index sits ahead of the conversation in the request, so any
    // mid-turn write would invalidate the prompt cache for the whole prefix.
    let jobs = pending_jobs(&session_dir, &index);
    let mut rows: Vec<BranchIndexEntry> = jobs.clone();
    rows.push(entry.clone());
    layout::append_index_batch(&session_dir, &rows).map_err(|e| ArchiveError::Io(e.to_string()))?;

    let index_len = index.len() + rows.len();
    let mut all = index;
    all.extend(rows);
    let projection = projection::render(&all, req.window);

    let live = layout::live_messages_path(req.conversations_dir, req.session_id);
    let keep_from_offset = std::fs::metadata(&live).map(|m| m.len()).unwrap_or(0);

    Ok(ArchiveOutcome {
        entry,
        keep_from_offset,
        projection,
        index_len,
        jobs: jobs.len(),
    })
}

/// Persist one finished subagent job. **No catalog row, no projection refresh**
/// — see [`perform`] step 5 for why the index write is deferred to the archive.
///
/// Returns the job id so the completion notice can name it.
pub fn write_job(
    conversations_dir: &Path,
    session_id: &str,
    contract: &ArchiveContract,
    span: &[String],
) -> std::io::Result<String> {
    let session_dir = layout::session_dir(conversations_dir, session_id);
    let id = layout::next_id(&session_dir, BranchKind::Job);
    let json = serde_json::to_vec(contract)?;
    layout::write_atomic(&session_dir.join(format!("{JOBS_DIR}/{id}.result.json")), &json)?;
    layout::write_atomic(
        &session_dir.join(format!("{JOBS_DIR}/{id}.result.md")),
        contract.render_detail().as_bytes(),
    )?;
    let mut audit = String::new();
    for line in span {
        audit.push_str(line);
        audit.push('\n');
    }
    layout::write_atomic(&session_dir.join(format!("{JOBS_DIR}/{id}.jsonl")), audit.as_bytes())?;
    Ok(id)
}

/// `{work_dir}/conversations` for a runtime work dir.
pub fn conversations_dir_of(work_dir: &Path) -> PathBuf {
    work_dir.join("conversations")
}

/// The contract a finished subagent answered with.
///
/// A job that could not answer in the schema (budget/timeout/cancel forced it
/// to stop) lands as [`Quality::Unstructured`] with its raw answer kept — the
/// work is never lost, and the validator never gets a vote on whether a result
/// survives.
pub fn job_contract(raw: &str) -> ArchiveContract {
    match serde_json::from_str::<ArchiveContract>(raw.trim()) {
        Ok(c) if !c.goal.trim().is_empty() && !c.conclusion.trim().is_empty() => {
            contract::validate(&c.goal, &c.conclusion, &c.evidence)
                .unwrap_or_else(|_| contract::unstructured(raw))
        }
        _ => contract::unstructured(raw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> ArchiveContract {
        contract::validate(
            "统一归档与子代理的输出契约",
            "一份校验器，两个调用方",
            &["branch/contract.rs::validate — 唯一校验器".to_string()],
        )
        .expect("valid")
    }

    fn session(tag: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let conv = dir.path().join("conversations");
        std::fs::create_dir_all(&conv).unwrap();
        // A live log, so the anchor has a file to measure.
        std::fs::write(conv.join(format!("{tag}.jsonl")), "{\"id\":\"m1\"}\n").unwrap();
        (dir, conv)
    }

    fn span() -> Vec<String> {
        vec![
            "{\"role\":\"user\",\"content\":\"归档吧\"}".to_string(),
            "{\"role\":\"assistant\",\"content\":\"好\"}".to_string(),
        ]
    }

    #[test]
    fn an_archive_writes_its_artifacts_then_its_catalog_row() {
        let (_dir, conv) = session("s1");
        let c = contract();
        let out = perform(&ArchiveRequest {
            conversations_dir: &conv,
            session_id: "s1",
            contract: &c,
            span: &span(),
            window: 50,
        })
        .expect("archived");

        let session_dir = conv.join("s1");
        assert!(session_dir.join("branches/B-00001.json").exists());
        assert!(session_dir.join("branches/B-00001.detail.md").exists());
        let audit = std::fs::read_to_string(session_dir.join("branches/B-00001.jsonl")).unwrap();
        assert_eq!(audit.lines().count(), 2, "the audit copy holds the span");
        assert_eq!(out.entry.messages, 2);
        assert!(out.projection.contains("B-00001"));
        assert_eq!(out.index_len, 1);
        assert_eq!(out.jobs, 0);
        // The log is untouched: no split, no rename, no truncation.
        let live = std::fs::read_to_string(conv.join("s1.jsonl")).unwrap();
        assert_eq!(live, "{\"id\":\"m1\"}\n");
        assert_eq!(out.keep_from_offset, live.len() as u64);
    }

    #[test]
    fn a_rejected_contract_leaves_the_disk_alone() {
        let (_dir, conv) = session("s2");
        let mut bad = contract();
        bad.conclusion = "字".repeat(600);
        let err = perform(&ArchiveRequest {
            conversations_dir: &conv,
            session_id: "s2",
            contract: &bad,
            span: &span(),
            window: 50,
        })
        .unwrap_err();
        assert!(matches!(err, ArchiveError::Contract(_)));
        assert!(!conv.join("s2").exists(), "no directory, not even an empty one");
    }

    #[test]
    fn a_job_enters_the_index_at_the_next_archive_not_before() {
        let (_dir, conv) = session("s3");
        let c = contract();
        let job = write_job(&conv, "s3", &c, &span()).expect("job written");
        assert_eq!(job, "J-00001");
        let session_dir = conv.join("s3");
        assert!(
            layout::read_index(&session_dir).is_empty(),
            "the job must not touch the index: the cache prefix would break"
        );

        let out = perform(&ArchiveRequest {
            conversations_dir: &conv,
            session_id: "s3",
            contract: &contract(),
            span: &span(),
            window: 50,
        })
        .expect("archived");
        assert_eq!(out.jobs, 1);
        let index = layout::read_index(&session_dir);
        assert_eq!(
            index.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            vec!["J-00001", "B-00001"],
            "finish order first, then the archive"
        );
        // A second archive does not re-index it.
        let out2 = perform(&ArchiveRequest {
            conversations_dir: &conv,
            session_id: "s3",
            contract: &contract(),
            span: &span(),
            window: 50,
        })
        .expect("archived twice");
        assert_eq!(out2.jobs, 0);
    }

    #[test]
    fn an_empty_trunk_archives_nothing() {
        let (_dir, conv) = session("s4");
        let err = perform(&ArchiveRequest {
            conversations_dir: &conv,
            session_id: "s4",
            contract: &contract(),
            span: &[],
            window: 50,
        })
        .unwrap_err();
        assert!(matches!(err, ArchiveError::NothingToArchive));
    }

    #[test]
    fn a_job_that_could_not_answer_in_the_schema_keeps_its_text() {
        let c = job_contract("I ran out of budget. Tests pass on linux/macos.");
        assert_eq!(c.quality, crate::branch::contract::Quality::Unstructured);
        assert!(c.conclusion.contains("Tests pass"));
        // And a well-formed answer goes through the validator untouched.
        let good = serde_json::json!({
            "goal": "g", "conclusion": "c",
            "evidence": ["branch/archive.rs::perform — 只在提交点写索引"]
        });
        assert_eq!(
            job_contract(&good.to_string()).quality,
            crate::branch::contract::Quality::Structured
        );
    }

    #[test]
    fn the_raw_span_pages_for_the_l3_view() {
        let (_dir, conv) = session("s5");
        perform(&ArchiveRequest {
            conversations_dir: &conv,
            session_id: "s5",
            contract: &contract(),
            span: &span(),
            window: 50,
        })
        .unwrap();
        let (page, eof) = crate::branch::store::read_raw(&conv, "s5", "B-00001", 0, 1).expect("raw");
        assert_eq!(page.len(), 1);
        assert!(page[0].contains("归档吧"), "verbatim line: {}", page[0]);
        assert!(!eof);
        let (page, eof) = crate::branch::store::read_raw(&conv, "s5", "B-00001", 1, 1).expect("raw");
        assert_eq!(page.len(), 1);
        assert!(eof);
        assert!(crate::branch::store::read_raw(&conv, "s5", "../etc/passwd", 0, 10).is_none());
    }
}