//! The explore-block identity contract on the page wire, end to end through the
//! real service.
//!
//! # The defect this file pins
//!
//! A chat surface holds one explore run's rows from two places: the page
//! (`GET /sessions/{sid}/messages`) and the live `record_complete` stream. Only
//! the page ever said anything about *runs*, so a client with both had to
//! rebuild the block structure itself — from array positions, coordinate
//! arithmetic and its own clock. When that reconstruction drifted, a stub
//! covered half a run, the leftover rows rendered as a SECOND explore chip
//! beside it, and the first chip (because "another explore block follows me")
//! read as "正在探索…" forever: the reported "two consecutive explore blocks, the
//! running one on top".
//!
//! The fix gives the block structure one author — `RecordTracker`, the
//! `transcript_row` taxonomy applied in log order — and puts its verdict on the
//! wire: every row names the record it belongs to (`block_id`, the record's
//! first row id — the same value an explore stub carries as its `id`) and says
//! whether that record is still growing (`block_open`). This test walks the real
//! `get_messages` in both projections and asserts the contract a surface groups
//! by, including the two facts the old client could not have known:
//!
//! - a stub's `id` equals the `block_id` of the rows it folds (identity, not a
//!   coordinate range, is what lets a client drop the duplicates);
//! - `block_open` is `true` ONLY on a run the log actually ends inside, and
//!   `false` on a complete run even when the window ends at it.
//!
//! Boot shape mirrors the other Tier-1 e2e files (real service, no HTTP): just
//! the metadata service over a seeded workspace.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use acowork_core::providers::traits::UsageInfo;
use acowork_runtime::middleware::domain::agent::session_state::{SharedLatestSession, SharedSessionSnapshots};
use acowork_runtime::service::agent_token::AgentTokenService;
use acowork_runtime::service::session_metadata::{MessageGroups, SessionMetadataService};
use acowork_runtime::middleware::domain::RuntimeSessionMetadataService;

struct NoopTokens;
impl AgentTokenService for NoopTokens {
    fn accumulate_llm_usage(&self, _usage: &UsageInfo) {}
    fn merge_token_totals(&self, _scanned: (Option<u64>, Option<u64>, Option<u64>, Option<u64>)) {}
    fn agent_token_totals(&self) -> (u64, u64, u64, u64) {
        (0, 0, 0, 0)
    }
    fn session_token_totals(&self, _sid: &str) -> Option<(u64, u64)> {
        None
    }
}

struct NoopChatUsage;
impl acowork_runtime::service::chat_usage::ChatUsageService for NoopChatUsage {
    fn record_chat_llm_usage(
        &self,
        _chat_session_id: &str,
        _chat_kind: &str,
        _usage: &UsageInfo,
        _provider_label: &str,
        _model_id: &str,
        _history_tokens: Option<u64>,
    ) {
    }
    fn forget_chat(&self, _chat_session_id: &str) -> bool {
        true
    }
    fn get_chat(&self, _chat_session_id: &str) -> Option<acowork_sqlite::ChatUsageRow> {
        None
    }
    fn ledger_totals(&self) -> (u64, u64, u64, u64) {
        (0, 0, 0, 0)
    }
}

const SID: &str = "s-identity";

fn service(work_dir: PathBuf) -> RuntimeSessionMetadataService {
    let snapshots: SharedSessionSnapshots = Arc::new(std::sync::RwLock::new(HashMap::new()));
    let latest: SharedLatestSession = Arc::new(std::sync::RwLock::new(None));
    RuntimeSessionMetadataService::new(
        work_dir,
        Arc::new(NoopTokens),
        Arc::new(NoopChatUsage),
        snapshots,
        latest,
        Arc::new(std::sync::RwLock::new(None)),
    )
}

fn row(id: &str, role: &str, content: &str, metadata: Option<&str>) -> String {
    let meta = match metadata {
        Some(m) => format!(r#","metadata":{m}"#),
        None => String::new(),
    };
    format!(
        r#"{{"id":"{id}","ts":"2026-11-09T08:00:00.000Z","role":"{role}","content":"{content}"{meta}}}"#
    )
}

fn tool_meta(name: &str, call_id: &str) -> String {
    format!(r#"{{"tool_name":"{name}","tool_call_id":"{call_id}"}}"#)
}

/// One closed turn (a complete explore run, then a bubble), then a second turn
/// whose explore run is still open at the end of the log.
fn seed(dir: &std::path::Path) -> PathBuf {
    let conv = dir.join("conversations");
    std::fs::create_dir_all(&conv).unwrap();
    let path = conv.join(format!("{SID}.jsonl"));
    let call = tool_meta("bash", "k1");
    let lines = [
        row("u1", "user", "go", None),
        row("t1", "thought", "reading", None),
        row("c1", "tool_call", "{}", Some(&call)),
        row("r1", "tool_result", "ok", Some(&call)),
        row("a1", "assistant", "done", None),
        row("u2", "user", "again", None),
        row("t2", "thought", "reading more", None),
        row("c2", "tool_call", "{}", Some(&call)),
    ];
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    path
}

/// `(identity, block_open)` per wire row, in wire order, using the SAME rule a
/// surface uses: `block_id ?? id` — a row without the field is its own record.
fn ids(page: &acowork_runtime::service::session_metadata::MessagesResponse) -> Vec<(String, String, bool)> {
    page.messages
        .iter()
        .map(|m| {
            let id = m["id"].as_str().unwrap_or_default().to_string();
            let block = m["block_id"].as_str().map(str::to_string).unwrap_or_else(|| id.clone());
            (id, block, m["block_open"].as_bool().unwrap_or(false))
        })
        .collect()
}

#[tokio::test]
async fn stub_page_keeps_the_trailing_run_raw_and_names_its_block() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let svc = service(dir.path().to_path_buf());

    let page = svc
        .get_messages(SID, None, None, true, MessageGroups::Stub)
        .await
        .expect("page read");
    let rows = ids(&page);
    assert_eq!(
        rows.iter().map(|(id, _, _)| id.as_str()).collect::<Vec<_>>(),
        vec!["u1", "t1", "a1", "u2", "t2", "c2"],
        "the closed run folds into one stub (id = the run's FIRST row); the \
         trailing run stays raw because a pending tool call may live there"
    );
    // The stub names its run, and that name is the block id of the rows it
    // folds — this equality is what replaces coordinate arithmetic on the
    // client (a stub's `id` is not a range test, it is an identity).
    assert_eq!(rows[1].1, "t1");
    assert!(!rows[1].2, "a collapsed run is complete by construction");
    // The trailing run is the only thing the log actually ends inside.
    assert_eq!(rows[4].1, "t2");
    assert!(rows[4].2, "the trailing run is still growing");
    assert_eq!(rows[5].1, "t2");
    assert!(rows[5].2);
    // Barriers are their own records and are never open.
    assert_eq!(rows[0].1, "u1");
    assert!(!rows[0].2);
    assert_eq!(rows[2].1, "a1");
    assert!(!rows[2].2);
}

#[tokio::test]
async fn raw_and_stub_pages_agree_about_every_block() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let svc = service(dir.path().to_path_buf());

    let raw = svc
        .get_messages(SID, None, None, true, MessageGroups::Raw)
        .await
        .expect("raw page read");
    let raw_ids = ids(&raw);
    // Every row of the closed run reports the run's first row id...
    for id in ["t1", "c1", "r1"] {
        let row = raw_ids.iter().find(|(rid, _, _)| rid == id).expect(id);
        assert_eq!(row.1, "t1", "{id} belongs to the run that t1 opened");
        assert!(!row.2, "a run followed by a bubble is closed");
    }
    // ...and the stub for that same run carries exactly that value as its `id`.
    let stub = svc
        .get_messages(SID, None, None, true, MessageGroups::Stub)
        .await
        .expect("stub page read");
    let stub_block = ids(&stub)
        .into_iter()
        .find(|(id, _, _)| id == "t1")
        .map(|(_, block, _)| block)
        .expect("stub for the closed run");
    assert_eq!(stub_block, "t1");
}

#[tokio::test]
async fn a_window_that_ends_before_the_log_never_claims_a_run_is_open() {
    // The half the old client got wrong from the other side: a window that
    // stops at a run's last row cannot know whether the run is finished. It
    // must say "closed", because claiming "open" is what leaves a finished run
    // spinning as "正在探索…".
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let svc = service(dir.path().to_path_buf());

    // [0, 5) ends exactly at the closed run's bubble-free boundary (the run is
    // rows 1..4, the bubble is row 4) — a window ending at row 4 excludes it.
    let page = svc
        .get_messages(SID, Some(0), Some(4), false, MessageGroups::Raw)
        .await
        .expect("raw page read");
    assert!(page.offset + u64::from(page.limit) < page.total);
    assert!(
        ids(&page).iter().all(|(_, _, open)| !*open),
        "a window that does not reach the log's end must not mark anything open"
    );
}