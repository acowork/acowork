//! End-to-end test for **context branches** (ADR-129) — one session, on a real
//! directory, through the real tools.
//!
//! What is real here: the three `context_*` tools, `ContextBranchRegistry` +
//! `BranchHost`, the archive transaction (`agent::archive::perform`), the
//! on-disk layout (`{work}/conversations/{sid}/…`), the writer's anchor row
//! (`ConversationSession::append_branch_index`), the restorer's replay from the
//! anchor, the job artifact writer, and the crash-recovery scan.
//!
//! What is *absent* on purpose: **a provider**. Archiving has no model call
//! (ADR-129 §5 — the tool's own arguments are the artifact), so a fixture that
//! needed one would be testing a design that no longer exists. If a future
//! change reintroduces a side call, this file stops compiling before it stops
//! being true.
//!
//! The flow, once per phase:
//!
//! ```text
//! trunk → context_archive(goal, conclusion, evidence)
//!       → branches/B-*.json + .detail.md + .jsonl (audit) → one index row
//!       → the loop clears memory to [system head] + [projection]
//!       → context_index (paging, per-turn page limit)
//!       → context_recall (goal+conclusion / full / budget gates)   ← B-*
//!       → job completion → jobs/J-* on disk, index untouched
//!       → next archive → J row then B row, one write            ← J-*
//!       → resume: anchor row + replay → the trunk is the trunk again
//!       → crash leftovers → healed, never dropped
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use acowork_core::tools::traits::{Tool, ToolContext};
use serde_json::json;

use acowork_runtime::agent::archive;
use acowork_runtime::agent::history::HistoryManager;
use acowork_runtime::agent::session::restorer::restore_history_from_jsonl;
use acowork_runtime::branch::contract::{self, Quality};
use acowork_runtime::branch::layout::{self, DEFAULT_INDEX_WINDOW};
use acowork_runtime::branch::recall::{self, RecallBudget};
use acowork_runtime::branch::projection;
use acowork_runtime::conversation::{ConversationSession, SessionConfig};
use acowork_runtime::tools::context_branch::{
    self, BranchHost, ContextBranchRegistry, PendingCommit,
};

const SID: &str = "sess-branch-e2e";

// ── fixtures ────────────────────────────────────────────────────────────

struct Session {
    _dir: tempfile::TempDir,
    conv: Arc<ConversationSession>,
    tools: Vec<Arc<dyn Tool>>,
    registry: Arc<ContextBranchRegistry>,
    work_dir: PathBuf,
    /// The in-memory trunk, serialized — what the loop hands the tool each round.
    trunk: Arc<std::sync::Mutex<Vec<String>>>,
}

/// One session on a real temp directory: writer, registry, the three tools, and
/// an in-memory trunk that the test keeps in sync with the writer.
fn session(window: usize) -> Session {
    let dir = tempfile::tempdir().unwrap();
    let committed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (conv, _config_rx, _state_rx) = ConversationSession::new(
        dir.path(),
        SID,
        SessionConfig {
            agent_id: "com.test.branch-e2e".to_string(),
            workspace_id: None,
            model: Some("mock-model".to_string()),
            provider: Some("mock".to_string()),
        },
        0,
        committed,
    )
    .expect("conversation session");
    let conv = Arc::new(conv);
    let registry = Arc::new(ContextBranchRegistry::new());
    let trunk = Arc::new(std::sync::Mutex::new(Vec::new()));
    registry.register_host(
        SID,
        BranchHost {
            conversations_dir: conv.conversations_dir().to_path_buf(),
            session_id: SID.to_string(),
            trunk: Arc::clone(&trunk),
            window,
            budget: Arc::new(std::sync::Mutex::new(RecallBudget::new(200_000))),
            pages: Arc::new(std::sync::Mutex::new(0)),
            // The session's catalog is loaded when the host is built, exactly
            // like a real session load.
            index: Arc::new(std::sync::Mutex::new(
                acowork_runtime::branch::layout::read_index(
                    &acowork_runtime::branch::layout::session_dir(
                        conv.conversations_dir(),
                        SID,
                    ),
                ),
            )),
        },
    );
    let tools = context_branch::tools::all_tools(registry.clone());
    let work_dir = dir.path().to_path_buf();
    Session {
        _dir: dir,
        conv,
        tools,
        registry,
        work_dir,
        trunk,
    }
}

impl Session {
    fn dir(&self) -> PathBuf {
        layout::session_dir(self.conv.conversations_dir(), SID)
    }

    fn log(&self) -> PathBuf {
        self.conv.conversations_dir().join(format!("{SID}.jsonl"))
    }

    /// The archived rows as they now live on disk (L3's source).
    fn audit_copy(&self, id: &str) -> Vec<String> {
        acowork_runtime::branch::store::read_raw(
            self.conv.conversations_dir(),
            SID,
            id,
            0,
            usize::MAX,
        )
        .map(|(rows, _)| rows)
        .unwrap_or_default()
    }

    fn ctx(&self) -> ToolContext {
        ToolContext {
            session_id: Some(SID.to_string()),
            work_dir: Some(self.work_dir.to_string_lossy().to_string()),
            ..Default::default()
        }
    }

    fn tool(&self, name: &str) -> Arc<dyn Tool> {
        self.tools
            .iter()
            .find(|t| t.spec().name == name)
            .cloned()
            .unwrap_or_else(|| panic!("tool {name} missing"))
    }

    /// Append one round to the writer **and** to the in-memory trunk, which is
    /// what the loop does at every round boundary.
    async fn round(&mut self, q: &str, a: &str) {
        self.conv.append_message("user", q, None);
        self.conv.append_message("assistant", a, None);
        self.conv.flush_pending().await.unwrap();
        if let Ok(mut trunk) = self.trunk.lock() {
            trunk.push(json!({"role": "user", "content": q}).to_string());
            trunk.push(json!({"role": "assistant", "content": a}).to_string());
        }
    }

    async fn archive_with(&self, args: serde_json::Value) -> acowork_core::tools::traits::ToolResult {
        self.tool(context_branch::TOOL_ARCHIVE)
            .execute_with_context(args, &self.ctx())
            .await
            .unwrap()
    }

    async fn archive(&self) -> String {
        let out = self
            .archive_with(json!({
                "goal": "把归档与子代理统一成一份契约",
                "conclusion": "一份校验器，两个调用方；日志不切分",
                "evidence": [
                    "branch/contract.rs::validate — 唯一校验器",
                    "`cargo test -p acowork-runtime branch::` 全绿"
                ]
            }))
            .await;
        assert!(out.ok, "archive failed: {:?}", out.error);
        out.content
    }

    async fn index(&self, args: serde_json::Value) -> String {
        let out = self
            .tool(context_branch::TOOL_INDEX)
            .execute_with_context(args, &self.ctx())
            .await
            .unwrap();
        // A refusal comes back as an error message; both are what the model sees.
        out.error.unwrap_or(out.content)
    }

    async fn recall_raw(&self, id: &str, full: bool) -> acowork_core::tools::traits::ToolResult {
        self.tool(context_branch::TOOL_RECALL)
            .execute_with_context(json!({ "id": id, "full": full }), &self.ctx())
            .await
            .unwrap()
    }

    async fn recall(&self, id: &str, full: bool) -> String {
        let out = self.recall_raw(id, full).await;
        assert!(
            out.ok,
            "recall of {id} (full={full}) failed: {:?}",
            out.error
        );
        out.content
    }

    /// The loop's live half of a commit: the archived span leaves the log, and
    /// memory is cleared to `[system head] + [projection]`.
    async fn apply_commit(&self, history: &mut HistoryManager) -> PendingCommit {
        let commits = self.registry.take_commits(SID);
        assert!(!commits.is_empty(), "the tool queued no commit");
        let commit = commits[0].clone();
        self.conv.truncate_front(commit.keep_from_offset);
        self.conv.flush_pending().await.unwrap();
        history.clear_to_projection(&commit.projection);
        if let Ok(mut trunk) = self.trunk.lock() {
            // What the loop does next round: the trunk becomes header+projection.
            trunk.clear();
        }
        commit
    }
}

// ── the flow ────────────────────────────────────────────────────────────

#[tokio::test]
async fn archive_index_recall_job_and_resume() {
    let mut s = session(DEFAULT_INDEX_WINDOW);
    let mut history = HistoryManager::new(200_000);

    for i in 0..4 {
        s.round(&format!("问题 {i}"), &format!("回答 {i}")).await;
    }
    let log_before = std::fs::read(s.log()).unwrap();

    // ── ① archive: the tool's arguments are the artifact ────────────────
    let text = s.archive().await;
    assert!(text.contains("B-00001"), "{text}");
    assert!(text.contains("8 条消息"), "the span is the in-memory trunk: {text}");

    let dir = s.dir();
    assert!(dir.join("branches/B-00001.json").exists());
    assert!(dir.join("branches/B-00001.detail.md").exists());
    let audit = std::fs::read_to_string(dir.join("branches/B-00001.jsonl")).unwrap();
    assert_eq!(audit.lines().count(), 8, "the audit copy holds every trunk row");

    // The tool round owns the disk transaction only; the log moves at the commit
    // (the in-flight answer still reads the rows it is answering from).
    assert_eq!(std::fs::read(s.log()).unwrap(), log_before);

    // ── ② the index row ────────────────────────────────────────────────
    let index = layout::read_index(&dir);
    assert_eq!(index.len(), 1);
    assert_eq!(index[0].id, "B-00001");
    assert_eq!(index[0].quality, Quality::Structured);
    assert!(index[0].brief.starts_with("把归档与子代理统一成一份契约 → "));
    assert!(
        index[0].detail.ends_with("B-00001.detail.md"),
        "the render is on disk"
    );

    // ── ③ the loop slides the window ───────────────────────────────────
    let commit = s.apply_commit(&mut history).await;
    assert!(commit.keep_from_offset > 0);
    // The archived span is gone from the log — archiving is a move, not a copy,
    // so nothing downstream has to infer a boundary.
    let log = std::fs::read_to_string(s.log()).unwrap_or_default();
    assert!(log.is_empty(), "the log should hold only unarchived rows: {log:?}");
    let audit = s.audit_copy("B-00001");
    assert_eq!(audit.len(), 8, "the audit copy holds every archived row");
    assert!(
        audit.iter().any(|r| r.contains("回答 0")),
        "the audit copy holds what the log gave up: {audit:?}"
    );
    let messages = history.messages();
    assert_eq!(messages.len(), 1, "cleared to the projection alone");
    assert!(messages[0].content.contains("B-00001"));

    // ── ④ paging the catalog ───────────────────────────────────────────
    // The whole catalog fits the resident window, so there is nothing *older* to
    // page to — the trunk projection already shows this branch.
    let page = s.index(json!({})).await;
    assert!(page.contains("翻到头"), "{page}");

    // ── ⑤ recall: two sizes, one derivation ────────────────────────────
    context_branch::begin_turn(
        &s.registry.host(SID).expect("host"),
    );
    let small = s.recall("B-00001", false).await;
    assert!(small.contains("目标：把归档与子代理统一成一份契约"), "{small}");
    assert!(small.contains("结论：一份校验器"), "{small}");
    assert!(
        !small.contains("branch/contract.rs::validate"),
        "evidence is not part of the cheap default: {small}"
    );
    let full = s.recall("B-00001", true).await;
    assert!(full.contains("做了什么："), "{full}");
    assert!(full.contains("branch/contract.rs::validate"), "{full}");

    // The per-turn allowance: two recalls, the third is refused.
    context_branch::begin_turn(&s.registry.host(SID).expect("host"));
    s.recall("B-00001", false).await;
    s.recall("B-00001", true).await;
    let third = s.recall_raw("B-00001", false).await;
    assert!(!third.ok);
    assert!(third.content.contains("recall_limit"), "{}", third.content);

    // ── ⑥ a job: artifacts at completion, index at the next archive ────
    let job_contract = archive::job_contract(
        &json!({
            "goal": "确认 CI 三平台矩阵",
            "conclusion": "windows-latest / macos-14 / ubuntu-22.04 全绿",
            "evidence": ["`.github/workflows/ci.yml:12` — 三平台 matrix"]
        })
        .to_string(),
    );
    let job_id = archive::write_job(
        s.conv.conversations_dir(),
        SID,
        &job_contract,
        &[json!({"role": "user", "content": "跑 CI"}).to_string()],
    )
    .expect("job written");
    assert_eq!(job_id, "J-00001");
    assert!(
        layout::read_index(&s.dir()).len() == 1,
        "a finished job must not touch the index: that is the prompt-cache rule"
    );
    assert!(s.dir().join("jobs/J-00001.result.json").exists());
    assert!(s.dir().join("jobs/J-00001.result.md").exists());

    // The next archive folds it in — job row first, then the archive row.
    s.round("再干一段", "干完了").await;
    let text = s.archive().await;
    assert!(text.contains("并同步了 1 条作业记录"), "{text}");
    let ids: Vec<String> = layout::read_index(&s.dir()).into_iter().map(|e| e.id).collect();
    assert_eq!(ids, vec!["B-00001", "J-00001", "B-00002"]);
    s.apply_commit(&mut history).await;

    context_branch::begin_turn(&s.registry.host(SID).expect("host"));
    let job = s.recall("J-00001", true).await;
    assert!(job.contains("windows-latest"), "{job}");
    assert!(job.contains("`.github/workflows/ci.yml:12`"), "{job}");

    // ── ⑦ resume from the anchor ───────────────────────────────────────
    let restored = restore_history_from_jsonl(&s.log(), None).expect("restore");
    let restored_text: String = restored
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    // Restore replays what the log still holds — the un-archived tail. The
    // archived rows are not replayed because they are no longer in the log, and
    // the catalog is re-derived from the index at open time, never from a row.
    assert!(
        !restored_text.contains("B-00002"),
        "the projection is re-derived at open, not restored from a row"
    );
    assert!(
        !restored_text.contains("问题 0"),
        "archived rows are gone from the log, so they cannot be replayed: {restored_text}"
    );
    // The open-time derivation the loop does instead.
    let projection_text = projection::render(&layout::read_index(&s.dir()), DEFAULT_INDEX_WINDOW);
    assert!(
        projection_text.contains("B-00002"),
        "the catalog is the projection source: {projection_text}"
    );
}

#[tokio::test]
async fn paging_walks_back_past_the_resident_window_two_pages_a_turn() {
    // The host's window is clamped to its minimum, so paging only has anything
    // to page when the catalog is longer than that window.
    let mut s = session(layout::MIN_INDEX_WINDOW);
    let total = layout::MIN_INDEX_WINDOW + 2;
    for n in 0..total {
        s.round(&format!("问题 {n}"), &format!("回答 {n}")).await;
        s.archive().await;
    }
    assert_eq!(layout::read_index(&s.dir()).len(), total);

    let first = s.index(json!({ "limit": 1 })).await;
    assert!(first.contains("B-00002"), "{first}");
    assert!(first.contains("更早的用 at=B-00002"), "{first}");

    let second = s.index(json!({ "at": "B-00002", "limit": 1 })).await;
    assert!(second.contains("B-00001"), "{second}");
    assert!(second.contains("已经到最早一条"), "{second}");

    // The third page of one turn is refused: the guard against browsing.
    let third = s.index(json!({ "at": "B-00001", "limit": 1 })).await;
    // Either the page cap or the head of the catalog stops it — a third page of
    // one turn must not be served.
    assert!(
        third.contains("单轮最多翻") || third.contains("翻到头"),
        "{third}"
    );
}

#[tokio::test]
async fn a_rejected_archive_leaves_no_trace() {
    let mut s = session(DEFAULT_INDEX_WINDOW);
    s.round("问题", "回答").await;

    // ① a schema violation: evidence with no location.
    let out = s
        .archive_with(json!({
            "goal": "g",
            "conclusion": "c",
            "evidence": ["改了一下解析器"]
        }))
        .await;
    assert!(!out.ok);
    assert!(out.error.unwrap().contains("no location"));

    // ② an empty conclusion.
    let out = s
        .archive_with(json!({ "goal": "g", "conclusion": "", "evidence": ["a/b.rs:1 — x"] }))
        .await;
    assert!(!out.ok);

    // ③ a brief over the cap: refused, never truncated.
    let long = "字".repeat(contract::MAX_BRIEF_CHARS);
    let out = s
        .archive_with(json!({
            "goal": long,
            "conclusion": "c",
            "evidence": ["a/b.rs:1 — x"]
        }))
        .await;
    assert!(!out.ok);
    assert!(out.error.unwrap().contains("512"));

    // Nothing on disk changed: not even the session directory.
    assert!(!s.dir().exists(), "a rejected contract writes nothing");
    assert!(s.registry.take_commits(SID).is_empty());
}

#[tokio::test]
async fn crash_leftovers_are_healed_never_dropped() {
    let mut s = session(DEFAULT_INDEX_WINDOW);
    s.round("问题一", "回答一").await;
    s.round("问题二", "回答二").await;
    let dir = s.dir();

    // Crash between the artifact writes and the index append.
    std::fs::create_dir_all(dir.join("branches")).unwrap();
    let c = contract::validate("g", "结论在", &["a/b.rs:1 — x".to_string()]).unwrap();
    std::fs::write(
        dir.join("branches/B-00003.json"),
        serde_json::to_vec(&c).unwrap(),
    )
    .unwrap();
    std::fs::write(dir.join("branches/B-00003.detail.md"), c.render_detail()).unwrap();
    std::fs::write(
        dir.join("branches/B-00003.jsonl"),
        "{\"role\":\"user\",\"content\":\"归档我\"}\n",
    )
    .unwrap();

    let healed = layout::recover_orphans(&dir);
    assert_eq!(healed, vec!["B-00003".to_string()]);
    let index = layout::read_index(&dir);
    assert_eq!(index.len(), 1);
    assert_eq!(index[0].brief, "g → 结论在", "derived from the contract, not guessed");
    assert_eq!(index[0].messages, 1);

    // A branch with no contract json stays out of the catalog: there is nothing
    // to validate and no brief to derive.
    std::fs::write(dir.join("branches/B-00004.jsonl"), "{}\n").unwrap();
    assert!(layout::recover_orphans(&dir).is_empty());
    assert_eq!(layout::read_index(&dir).len(), 1);
    assert!(dir.join("branches/B-00004.jsonl").exists(), "recovery never deletes");
}

#[tokio::test]
async fn the_audit_copy_is_what_the_session_actually_held() {
    // The span comes from memory, so a session whose log and memory disagree
    // (a crash, a replayed import) still archives what the model was looking at.
    let mut s = session(DEFAULT_INDEX_WINDOW);
    s.round("真实的一轮", "真实的一答").await;
    {
        let mut trunk = s.trunk.lock().unwrap();
        trunk.clear();
        trunk.push(json!({"role": "user", "content": "内存里的问题"}).to_string());
    }
    s.archive().await;
    let audit = std::fs::read_to_string(s.dir().join("branches/B-00001.jsonl")).unwrap();
    assert!(audit.contains("内存里的问题"), "the audit copy follows memory: {audit}");
    assert_eq!(audit.lines().count(), 1);
    // And the index counts what was archived, not what the log holds.
    assert_eq!(layout::read_index(&s.dir())[0].messages, 1);
}

#[tokio::test]
async fn a_job_that_ran_out_of_budget_still_lands() {
    let mut s = session(DEFAULT_INDEX_WINDOW);
    s.round("问题", "回答").await;
    // No JSON at all: the subagent was force-finalised mid-thought.
    let c = archive::job_contract("预算用尽，测试在 linux 上通过，macos 还没跑");
    assert_eq!(c.quality, Quality::Unstructured);
    let id = archive::write_job(s.conv.conversations_dir(), SID, &c, &[]).unwrap();
    s.archive().await;

    let index = layout::read_index(&s.dir());
    let job = index.iter().find(|e| e.id == id).expect("job indexed");
    assert_eq!(job.quality, Quality::Unstructured);
    assert!(job.brief.contains("预算用尽"), "brief falls back to the first line");

    context_branch::begin_turn(&s.registry.host(SID).expect("host"));
    let out = s.recall(&id, true).await;
    assert!(out.contains("macos 还没跑"), "the raw answer is never lost: {out}");
}

#[tokio::test]
async fn the_projection_is_what_the_model_reads_instead_of_the_history() {
    let mut s = session(DEFAULT_INDEX_WINDOW);
    let mut history = HistoryManager::new(200_000);
    history.append(acowork_core::providers::traits::ChatMessage::system("identity"));

    for i in 0..3 {
        s.round(&format!("问题 {i}"), &format!("回答 {i}")).await;
        history.append(acowork_core::providers::traits::ChatMessage::user(format!("问题 {i}")));
        history.append(acowork_core::providers::traits::ChatMessage::assistant(format!("回答 {i}")));
    }
    s.archive().await;
    s.apply_commit(&mut history).await;

    let messages = history.messages();
    assert_eq!(messages[0].content, "identity", "the system head never moves");
    assert_eq!(messages.len(), 2, "identity + projection");
    let projection_text = &messages[1].content;
    assert!(projection_text.contains("B-00001"));
    assert!(projection_text.contains("把归档与子代理统一成一份契约"));

    // The projection is a pure function of the index: re-rendering it from disk
    // gives the same text, so nothing can drift.
    let rendered = projection::render(&layout::read_index(&s.dir()), DEFAULT_INDEX_WINDOW);
    assert_eq!(
        projection::framed(&rendered),
        *projection_text,
        "the window is derived, never remembered"
    );
}

#[tokio::test]
async fn a_session_ceiling_stops_recall_even_on_a_fresh_turn() {
    let mut s = session(DEFAULT_INDEX_WINDOW);
    s.round("问题", "回答").await;
    s.archive().await;

    // A tiny usable window: hard = 40% of 100 = 40 tokens, below one body.
    if let Ok(mut budget) = s.registry.host(SID).expect("host").budget.lock() {
        *budget = RecallBudget::new(100);
    }
    s.recall("B-00001", true).await; // one big read is always allowed
    context_branch::begin_turn(&s.registry.host(SID).expect("host"));
    let refused = s.recall_raw("B-00001", false).await;
    assert!(!refused.ok);
    assert!(
        refused.content.contains("recall_budget_exhausted"),
        "{}",
        refused.content
    );
    assert!(refused.content.contains("brief"), "the refusal names the alternative");
}

#[test]
fn the_brief_cap_is_one_number_for_display_and_validation() {
    // Nothing may drift: the projection clamps a legacy row at the same cap the
    // validator rejects a new one at.
    assert_eq!(projection::MAX_BRIEF_CHARS, contract::MAX_BRIEF_CHARS);
    assert_eq!(recall::FULL_TOKENS, 4_000);
}