//! End-to-end test for **context branches** (ADR-129) and the subagent `Job`
//! branch merge — one session, on a real directory, through the real tools.
//!
//! What is real here: the three `context_*` tools, `ContextBranchRegistry` +
//! `BranchHost`, the archive transaction (`agent::archive::perform`), the
//! on-disk layout (`{work}/conversations/{sid}/…`), the writer's anchor row
//! (`ConversationSession::append_branch_index`), the restorer's replay from the
//! anchor, `HistoryManager`'s projection install, and the crash-recovery scan.
//!
//! What is stubbed: only the provider. The archive's side call is a model call
//! by construction, so a fixed JSON answer is the faithful way to drive it — no
//! network, no key.
//!
//! The flow the test walks is the design's §3 transaction, once per phase:
//!
//! ```text
//! rounds → context_archive → branch files + index row → trunk slides
//!        → context_index (paging, per-turn limit)
//!        → context_recall (conclusion / full / budget gates)  ← B-*
//!        → job branch → context_recall(J-*)                    ← J-*
//!        → resume (restore from the anchor) → the trunk is the trunk again
//!        → crash leftovers → healed, never dropped
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;

use acowork_core::providers::traits::{
    ChatMessage, ChatRequest, ChatResponse, Provider, StreamEvent,
};
use acowork_core::tools::traits::{Tool, ToolContext};
use async_trait::async_trait;
use serde_json::json;

use acowork_runtime::agent::archive;
use acowork_runtime::agent::history::HistoryManager;
use acowork_runtime::agent::session::restorer::restore_history_from_jsonl;
use acowork_runtime::branch::layout::{self, BranchKind, DEFAULT_INDEX_WINDOW};
use acowork_runtime::branch::projection;
use acowork_runtime::conversation::{
    ConversationSession, SessionConfig,
};
use acowork_runtime::tools::context_branch::{
    self, BranchHost, ContextBranchRegistry, PendingCommit,
};

const SID: &str = "sess-branch-e2e";

// ── the stubbed model ───────────────────────────────────────────────────

/// Answers every call with the same archived-detail JSON.
///
/// `MockProvider` pops one scripted answer per call, which turns the third
/// archive of a test into the crate's default sentence; the archive path reads
/// that as a contract violation. A repeating provider keeps the fixture honest
/// about what it is: one canned side call, any number of times.
struct Archivist {
    answer: String,
    calls: std::sync::atomic::AtomicUsize,
}

impl Archivist {
    fn new(answer: &str) -> Arc<Self> {
        Arc::new(Self {
            answer: answer.to_string(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl Provider for Archivist {
    fn name(&self) -> &str {
        "archivist"
    }

    async fn chat(&self, _request: ChatRequest) -> acowork_core::error::Result<ChatResponse> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(ChatResponse {
            content: self.answer.clone(),
            ..Default::default()
        })
    }

    async fn chat_stream(
        &self,
        _request: ChatRequest,
    ) -> acowork_core::error::Result<Box<dyn futures_core::Stream<Item = StreamEvent> + Send>>
    {
        unimplemented!("the archive side call never streams")
    }

    async fn chat_token_count(&self, messages: &[ChatMessage]) -> acowork_core::error::Result<u64> {
        Ok(acowork_runtime::token::count_text(
            &messages
                .iter()
                .map(|m| m.content.clone())
                .collect::<Vec<_>>()
                .join("\n"),
        ) as u64)
    }
}

/// A well-formed side-call answer whose `intents` count the caller can match.
fn archive_answer(intents: usize, conclusion: &str, brief: &str) -> String {
    let intents: Vec<String> = (1..=intents).map(|i| format!("诉求 {i}")).collect();
    json!({
        "brief": brief,
        "conclusion": conclusion,
        "details": format!("细节：{}", "确切路径/行号 ".repeat(50)),
        "intents": intents,
    })
    .to_string()
}

// ── fixtures ────────────────────────────────────────────────────────────

struct Session {
    _dir: tempfile::TempDir,
    conv: Arc<ConversationSession>,
    tools: Vec<Arc<dyn Tool>>,
    registry: Arc<ContextBranchRegistry>,
    work_dir: PathBuf,
}

/// One session on a real temp directory: writer, registry, the three tools.
fn session(answer: &str, window: usize) -> Session {
    let dir = tempfile::tempdir().unwrap();
    let committed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (conv, _config_rx, _state_rx) = ConversationSession::new(
        dir.path(),
        SID,
        SessionConfig {
            agent_id: "com.test.branch-e2e".to_string(),
            workspace_id: None,
            model: Some("archivist".to_string()),
            provider: Some("archivist".to_string()),
        },
        0,
        committed,
    )
    .expect("conversation session");
    let conv = Arc::new(conv);
    let registry = Arc::new(ContextBranchRegistry::new());
    let provider = Archivist::new(answer);
    registry.register_host(
        SID,
        BranchHost {
            provider: provider.clone(),
            model: "archivist".to_string(),
            provider_label: "archivist".to_string(),
            conversations_dir: conv.conversations_dir().to_path_buf(),
            session_id: SID.to_string(),
            identity: None,
            window,
            budget: Arc::new(std::sync::Mutex::new(
                acowork_runtime::branch::recall::RecallBudget::new(200_000),
            )),
            pages: Arc::new(std::sync::Mutex::new(0)),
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
    }
}

impl Session {
    fn dir(&self) -> PathBuf {
        layout::session_dir(self.conv.conversations_dir(), SID)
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

    async fn archive(&self, hint: Option<&str>) -> String {
        let args = match hint {
            Some(h) => json!({ "hint": h }),
            None => json!({}),
        };
        let out = self
            .tool(context_branch::TOOL_ARCHIVE)
            .execute_with_context(args, &self.ctx())
            .await
            .unwrap();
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
            "recall {id} failed: {:?} / {}",
            out.error, out.content
        );
        out.content
    }

    /// Append a complete round trip as the loop would, and make it durable.
    async fn round(&self, q: &str, a: &str) {
        self.conv
            .append_message("user", q, None);
        self.conv
            .append_message("assistant", a, None);
        self.conv.flush_pending().await.unwrap();
    }

    /// The loop's live half of a commit: anchor row + trunk slide.
    async fn apply_commit(&self) -> PendingCommit {
        let commits = self.registry.take_commits(SID);
        assert!(!commits.is_empty(), "the tool queued no commit");
        let commit = commits[0].clone();
        self.conv.append_branch_index(
            &commit.projection,
            commit.keep_from_offset,
            &commit.branch,
        );
        self.conv.flush_pending().await.unwrap();
        commit
    }
}

// ── the flow ────────────────────────────────────────────────────────────

#[tokio::test]
async fn archive_index_recall_job_and_resume() {
    let answer = archive_answer(
        2,
        "确定 CAMERA 权限走运行时申请，统一走 build_mobile.ps1；iOS 权限文案未决",
        "确认 CAMERA + 运行时申请，统一走 build_mobile.ps1，iOS 文案未决",
    );
    let s = session(&answer, DEFAULT_INDEX_WINDOW);

    // A session that already has identity + four complete rounds.
    s.conv.append_message("system", "identity: test agent", None);
    s.round("把移动端相机权限配上", "已改 build_mobile.ps1").await;
    s.round("CI 矩阵确认一下", "三平台：win/mac/ubuntu").await;
    s.round("顺便看下签名配置", "签名走 release keystore").await;
    s.round("归档一下之前的部分", "好的").await;
    assert_eq!(layout::read_index(&s.dir()).len(), 0, "nothing archived yet");

    // ── ① archive: the trunk cut, the branch files, the index row ──────
    let out = s.archive(Some("重点是权限方案")).await;
    assert!(out.contains("B-00001"), "got {out}");
    let index = layout::read_index(&s.dir());
    assert_eq!(index.len(), 1);
    let branch = &index[0];
    assert_eq!(branch.kind, BranchKind::Archive);
    assert_eq!(branch.id, "B-00001");
    assert!(
        branch.brief.starts_with("确认 CAMERA + 运行时申请"),
        "brief is the model's conclusion, not a diary: {}",
        branch.brief
    );
    // ADR-061 §13.2 revision: every user message of the span is traceable.
    assert_eq!(
        branch.intents.len(),
        branch_intents_expected(branch.messages),
        "one intent per user message in the span"
    );
    assert!(branch.intents.iter().any(|i| i.contains("相机权限")));

    let span_rows = layout::count_lines(&branch.raw_path(&s.dir()));
    assert_eq!(span_rows, branch.messages, "raw span is on disk, verbatim");
    let detail = std::fs::read_to_string(branch.detail_path(&s.dir())).unwrap();
    assert!(detail.starts_with("## 结论\n"));
    assert!(detail.contains("## 细节"));

    // ── ② the trunk slides: anchor row + projection + last two rounds ──
    let commit = s.apply_commit().await;
    assert!(commit.projection.starts_with("B-00001 · "));
    let path = s.conv.session_path().to_path_buf();
    let anchor = layout::last_branch_anchor_offset(&path).expect("anchor row written");
    assert!(anchor > 0);

    // The resume path: replay from the anchor, then re-render the catalog.
    let restored = restore_history_from_jsonl(&path, Some(anchor)).unwrap();
    let trunk: Vec<&str> = restored
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect();
    assert!(
        trunk[0].contains("identity"),
        "identity survives the replay: {trunk:?}"
    );
    assert!(
        !trunk.iter().any(|c| c.contains("把移动端相机权限配上")),
        "the archived round is not replayed: {trunk:?}"
    );
    assert!(
        !trunk.iter().any(|c| c.contains("CI 矩阵确认一下")),
        "older rounds are in the branch, not the trunk: {trunk:?}"
    );
    assert!(
        trunk.iter().any(|c| c.contains("顺便看下签名配置")),
        "the last two round trips stay verbatim: {trunk:?}"
    );
    assert!(
        trunk.iter().any(|c| c.contains("归档一下之前的部分")),
        "the newest round is in the trunk: {trunk:?}"
    );
    assert!(restored.had_compaction, "the anchor marks history as cut");

    let mut history = HistoryManager::new(1_000_000);
    for m in &restored.messages {
        history.append(m.clone());
    }
    history.set_branch_index(&index_projection(&s.dir(), DEFAULT_INDEX_WINDOW));
    assert_eq!(
        history.messages()[1].name.as_deref(),
        Some("branch_index"),
        "the catalog is the first non-system message"
    );

    // ── ③ more archives: index grows, ids stay monotonic ───────────────
    for (i, brief) in ["第二段结论", "第三段结论", "第四段结论"].iter().enumerate() {
        let per_branch = archive_answer(
            2,
            &format!("{brief}：具体值 B-0000{}", i + 2),
            &format!("{brief}：具体值"),
        );
        // A new side-call answer per archive — the fixture cannot be static
        // and still prove that each brief reaches the catalog.
        s.registry.register_host(
            SID,
            BranchHost {
                provider: Archivist::new(&per_branch),
                model: "archivist".to_string(),
                provider_label: "archivist".to_string(),
                conversations_dir: s.conv.conversations_dir().to_path_buf(),
                session_id: SID.to_string(),
                identity: None,
                window: 2,
                budget: Arc::new(std::sync::Mutex::new(
                    acowork_runtime::branch::recall::RecallBudget::new(200_000),
                )),
                pages: Arc::new(std::sync::Mutex::new(0)),
            },
        );
        s.round("再来一轮", "好").await;
        s.round("继续", "好").await;
        s.archive(None).await;
        s.apply_commit().await;
    }
    let index = layout::read_index(&s.dir());
    assert_eq!(index.len(), 4, "four archives, four catalog rows");
    assert_eq!(
        index.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["B-00001", "B-00002", "B-00003", "B-00004"],
        "ids are monotonic and never renumbered"
    );

    // ── ④ context_index: paging, cursor, per-turn ceiling ──────────────
    // The host window is 2, so page one is exactly the two rows the resident
    // catalog does not already show, and it starts at the oldest row.
    // A mistyped cursor costs nothing: the page allowance is spent only when a
    // page actually renders.
    let typo = s.index(json!({"at": "B-99999"})).await;
    assert!(typo.contains("目录里没有"), "got {typo}");
    let page1 = s.index(json!({})).await;
    assert!(
        page1.starts_with("B-00001 · "),
        "the first page continues where the resident window stops: {page1}"
    );
    assert!(page1.contains("B-00002 · "), "got {page1}");
    assert!(page1.contains("本页 2 条（B-00001…B-00002）"), "got {page1}");
    assert!(page1.contains("已经到最早一条"), "got {page1}");

    // `at` walks backwards from a known id, excluding it.
    let page2 = s.index(json!({"at": "B-00002"})).await;
    assert!(page2.contains("本页 1 条（B-00001…B-00001）"), "got {page2}");

    // Third page in the same turn is refused (the anti-browsing gate).
    let page3 = s.index(json!({"at": "B-00003"})).await;
    assert!(page3.contains("单轮最多翻"), "got {page3}");

    // ── ⑤ context_recall: two sizes + the budget gates ─────────────────
    context_branch::begin_turn(&s.registry.host(SID).unwrap());

    let small = s.recall("B-00001", false).await;
    assert!(small.contains("[B-00001 · 结论]"), "got {small}");
    assert!(
        acowork_runtime::token::count_text(&small) < 600,
        "the default recall is the conclusion, not the file"
    );
    assert!(small.contains("本会话已召回"), "the return carries the budget line");

    let big = s.recall("b-00002", true).await; // case-insensitive id
    assert!(big.contains("确切路径/行号"), "full=true returns the details");
    assert!(big.contains("[B-00002 · 全文]"), "got {big}");

    // Third recall in one turn: refused, and the refusal names the way out.
    let third = s.recall_raw("B-00003", false).await;
    assert!(!third.ok);
    assert!(third.content.contains("单轮最多 2 次"), "got {}", third.content);

    // The refusal is not sticky across turns.
    context_branch::begin_turn(&s.registry.host(SID).unwrap());
    assert!(s.recall("B-00003", false).await.contains("[B-00003 · 结论]"));

    // An id that does not exist says so, with the shape of a real one.
    let missing = s.recall_raw("B-00999", false).await;
    assert!(!missing.ok && missing.error.unwrap().contains("B-00007"));

    // ── ⑥ the hard ceiling: measure, then refuse with a path forward ───
    {
        let host = s.registry.host(SID).unwrap();
        let mut budget = host.budget.lock().unwrap();
        *budget = acowork_runtime::branch::recall::RecallBudget::new(1_000);
        budget.charge(400); // hard = 40% of usable = 400
        budget.begin_turn();
    }
    let exhausted = s.recall_raw("B-00001", false).await;
    assert!(!exhausted.ok);
    assert!(
        exhausted.content.contains("recall_budget_exhausted"),
        "got {}",
        exhausted.content
    );

    // A new session-level ledger: the ceiling above is a per-session fact and
    // the test has just spent it.
    {
        let host = s.registry.host(SID).unwrap();
        *host.budget.lock().unwrap() =
            acowork_runtime::branch::recall::RecallBudget::new(200_000);
    }

    // ── ⑦ a subagent job is just another branch (design §8) ────────────
    let entry = archive::commit_job_branch(
        s.conv.conversations_dir(),
        SID,
        "CI 三平台矩阵已确认：windows-latest / macos-14 / ubuntu-22.04\n\n完整耗时明细见报告",
        &[
            json!({"role": "user", "content": "查清 CI 三平台构建矩阵"}).to_string(),
            json!({"role": "assistant", "content": "矩阵见结果"}).to_string(),
        ],
        4_200,
    )
    .expect("job branch committed");
    assert_eq!(entry.id, "J-00001");
    assert_eq!(entry.kind, BranchKind::Job);
    assert!(
        entry.brief.starts_with("CI 三平台矩阵已确认"),
        "brief = the job's own first line, no second summarisation"
    );

    context_branch::begin_turn(&s.registry.host(SID).unwrap());
    let job = s.recall("J-00001", false).await;
    assert!(job.contains("[J-00001 · 结果首段]"), "got {job}");
    assert!(job.contains("macos-14"), "the job's conclusion is served");
    // One entry point for both kinds — the model never has to know which.
    assert!(s.recall("B-00004", false).await.contains("[B-00004 · 结论]"));

    // ── ⑧ crash leftovers: healed, never dropped ───────────────────────
    let orphan = s.dir().join("branches/B-00077.detail.md");
    std::fs::write(&orphan, "## 结论\n崩溃前写下的结论\n\n## 细节\n…").unwrap();
    std::fs::write(
        s.dir().join("branches/B-00077.jsonl"),
        "{\"role\":\"user\"}\n{\"role\":\"assistant\"}\n",
    )
    .unwrap();
    let healed = layout::recover_orphans(&s.dir());
    assert_eq!(healed, vec!["B-00077".to_string()]);
    let index = layout::read_index(&s.dir());
    assert!(
        index.iter().any(|e| e.id == "B-00077" && e.brief.contains("崩溃前写下的结论")),
        "the orphan got an index row from its own first line"
    );
    context_branch::begin_turn(&s.registry.host(SID).unwrap());
    assert!(s
        .recall("B-00077", false)
        .await
        .contains("崩溃前写下的结论"));

    // Recovering twice must not duplicate the row.
    assert!(layout::recover_orphans(&s.dir()).is_empty());

    // A raw span without its detail is a crash *between* the two writes: the
    // bytes stay, but the catalog must not advertise something recall cannot
    // serve.
    std::fs::write(
        s.dir().join("branches/B-00088.jsonl"),
        "{\"role\":\"user\",\"content\":\"半次归档\"}\n",
    )
    .unwrap();
    assert!(layout::recover_orphans(&s.dir()).is_empty());
    assert!(!layout::read_index(&s.dir()).iter().any(|e| e.id == "B-00088"));
    assert!(s.dir().join("branches/B-00088.jsonl").exists());
}

#[tokio::test]
async fn a_rejected_archive_leaves_no_trace() {
    // ① The model answers something that is not the contract.
    for (tag, answer) in [
        ("garbage", "好的，我来分析一下这段对话。".to_string()),
        (
            "intents",
            json!({
                "brief": "确认了权限方案",
                "conclusion": "结论",
                "details": "细节",
                "intents": ["只有一条"],
            })
            .to_string(),
        ),
    ] {
        let s = session(&answer, DEFAULT_INDEX_WINDOW);
        s.conv.append_message("system", "identity", None);
        for i in 1..=4 {
            s.round(&format!("q{i}"), &format!("a{i}")).await;
        }
        let before = std::fs::read_to_string(s.conv.session_path()).unwrap();

        let out = s
            .tool(context_branch::TOOL_ARCHIVE)
            .execute_with_context(json!({}), &s.ctx())
            .await
            .unwrap();
        assert!(!out.ok, "[{tag}] a bad side call must fail the archive");
        assert!(
            out.error.as_deref().unwrap_or_default().contains("归档"),
            "[{tag}] got {:?}",
            out.error
        );

        // Zero side effects: no branch file, no index row, no anchor, no
        // content deleted (design §3: fail loud, change nothing).
        assert!(layout::read_index(&s.dir()).is_empty(), "[{tag}]");
        assert!(
            std::fs::read_dir(s.dir().join("branches"))
                .map(|mut d| d.next().is_none())
                .unwrap_or(true),
            "[{tag}] no branch files"
        );
        assert_eq!(
            std::fs::read_to_string(s.conv.session_path()).unwrap(),
            before,
            "[{tag}] the log is untouched"
        );
        assert!(s.registry.take_commits(SID).is_empty(), "[{tag}]");
    }
}

/// How many user messages a span of `messages` rows contains: the fixture
/// appends one user row per round, and the archive never cuts inside a round.
fn branch_intents_expected(messages: usize) -> usize {
    // The first archived span of the fixture holds q1/a1/q2/a2 → 2 user rows.
    // Later spans are cut the same way, so the ratio is "half, rounded up".
    messages.div_ceil(2)
}

/// Render the catalog the way the loop does, from the index on disk.
fn index_projection(dir: &Path, window: usize) -> String {
    projection::render(&layout::read_index(dir), window)
}