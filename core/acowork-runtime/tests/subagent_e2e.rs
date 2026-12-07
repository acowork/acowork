//! End-to-end test for the **sub-agent background job** feature (branch
//! `feat/sub-agent`).
//!
//! What is "end to end" here, and what is not:
//!
//! - Real: the real `SubagentJobManager` registry, the real `runner::run` loop,
//!   the real tool-dispatch path (`loop_tools::execute_single_tool_output`), the
//!   real approval middleware (`RefuseGated` → `approval_policy`), the real
//!   completion-notice queue and the real `subagent_spawn` / `subagent_control`
//!   tool entry points.
//! - Stubbed: the LLM. A provider is an interface; the feature's contract is
//!   "provider → tools → provider until the job ends", so a scripted provider is
//!   the faithful way to drive it. **No network, no API key, no HTTP mock** —
//!   the providers below return `ChatResponse` values inline.
//! - Not covered (see `docs/plan/zh/feat-sub-agent-e2e-report.md`): the agent-loop
//!   wiring (`AgentLoop::register_subagent_host`, notice injection into a real
//!   conversation), the MQTT/SessionState push, and the Desktop/TS side.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acowork_core::permission::ShellApprovalThreshold;
use acowork_core::providers::traits::{
    ChatMessage, ChatRequest, ChatResponse, FunctionCall, Provider, StreamEvent, ToolCall, UsageInfo,
};
use acowork_core::tools::traits::{Tool, ToolContext, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;

use acowork_runtime::security::shell_risk::ShellRiskRules;
use acowork_runtime::security::tool_approval::{RefuseGated, ToolApproval};
use acowork_runtime::tools::subagent::SubagentHost;
use acowork_runtime::tools::subagent::jobs::{
    SpawnRequest, SubagentJobManager, SubagentJobView, SubagentLimits, SubagentState,
};
use acowork_runtime::tools::subagent::tools::{SubagentControlTool, SubagentSpawnTool};
use acowork_runtime::tools::subagent::{MAX_CONCURRENT_JOBS, MAX_PROMPT_CHARS};

const SESSION: &str = "sess-e2e";

// ── test doubles ────────────────────────────────────────────────────────

/// Every request the runner sent, so a test can prove *what the job did* and
/// not only what it returned.
type Recorder = Arc<Mutex<Vec<ChatRequest>>>;

fn recorder() -> Recorder {
    Arc::new(Mutex::new(Vec::new()))
}

fn with_usage(mut r: ChatResponse, total: u64) -> ChatResponse {
    r.usage = Some(UsageInfo {
        prompt_tokens: total / 2,
        completion_tokens: total / 2,
        total_tokens: total,
        ..Default::default()
    });
    r
}

fn answer(text: &str, total: u64) -> ChatResponse {
    with_usage(
        ChatResponse {
            content: text.to_string(),
            ..Default::default()
        },
        total,
    )
}

fn tool_call(id: &str, name: &str, args: &str) -> ChatResponse {
    with_usage(
        ChatResponse {
            content: String::new(),
            tool_calls: Some(vec![ToolCall {
                id: id.to_string(),
                call_type: "function".to_string(),
                function: FunctionCall {
                    name: name.to_string(),
                    arguments: args.to_string(),
                },
            }]),
            ..Default::default()
        },
        20,
    )
}

fn no_stream() -> acowork_core::error::Result<Box<dyn futures_core::Stream<Item = StreamEvent> + Send>>
{
    unimplemented!("the subagent runner never streams in v1")
}

/// One scripted turn: what the provider answers, and it may hold a permit
/// first so the test can observe the job mid-flight.
enum Step {
    Say(&'static str),
    Call(&'static str, &'static str),
}

/// A provider that walks a scripted list of turns, taking one semaphore permit
/// before each. Permits are what make "the job is running right now" a fact
/// instead of a race.
struct Scripted {
    steps: Vec<Step>,
    gate: Arc<tokio::sync::Semaphore>,
    seen: Recorder,
    answers: AtomicUsize,
    done: Arc<tokio::sync::Notify>,
}

impl Scripted {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps,
            gate: Arc::new(tokio::sync::Semaphore::new(0)),
            seen: recorder(),
            answers: AtomicUsize::new(0),
            done: Arc::new(tokio::sync::Notify::new()),
        }
    }
}

#[async_trait]
impl Provider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }
    async fn chat(&self, request: ChatRequest) -> acowork_core::error::Result<ChatResponse> {
        let n = self.answers.fetch_add(1, Ordering::SeqCst);
        self.seen.lock().unwrap().push(request);
        // Holding a permit models "the model is still thinking".
        let _permit = self.gate.acquire().await.expect("gate never closes");
        let step = self
            .steps
            .get(n)
            .or_else(|| self.steps.last())
            .expect("a scripted provider needs at least one step");
        self.done.notify_waiters();
        Ok(match step {
            Step::Say(t) => answer(t, 100),
            Step::Call(name, args) => tool_call(&format!("call-{n}"), name, args),
        })
    }
    async fn chat_stream(
        &self,
        _request: ChatRequest,
    ) -> acowork_core::error::Result<Box<dyn futures_core::Stream<Item = StreamEvent> + Send>> {
        no_stream()
    }
    async fn chat_token_count(&self, _m: &[ChatMessage]) -> acowork_core::error::Result<u64> {
        Ok(0)
    }
}

/// Calls a tool forever, ignoring the soft landing: the runaway case.
struct AlwaysToolCall {
    seen: Recorder,
}

#[async_trait]
impl Provider for AlwaysToolCall {
    fn name(&self) -> &str {
        "scripted-always-tool-call"
    }
    async fn chat(&self, request: ChatRequest) -> acowork_core::error::Result<ChatResponse> {
        self.seen.lock().unwrap().push(request);
        Ok(tool_call("call-loop", "probe", "{}"))
    }
    async fn chat_stream(
        &self,
        _r: ChatRequest,
    ) -> acowork_core::error::Result<Box<dyn futures_core::Stream<Item = StreamEvent> + Send>> {
        no_stream()
    }
    async fn chat_token_count(&self, _m: &[ChatMessage]) -> acowork_core::error::Result<u64> {
        Ok(0)
    }
}

/// Never answers — for the wall-clock abort.
struct NeverAnswers;

#[async_trait]
impl Provider for NeverAnswers {
    fn name(&self) -> &str {
        "scripted-never"
    }
    async fn chat(&self, _r: ChatRequest) -> acowork_core::error::Result<ChatResponse> {
        futures_util::future::pending::<()>().await;
        unreachable!()
    }
    async fn chat_stream(
        &self,
        _r: ChatRequest,
    ) -> acowork_core::error::Result<Box<dyn futures_core::Stream<Item = StreamEvent> + Send>> {
        no_stream()
    }
    async fn chat_token_count(&self, _m: &[ChatMessage]) -> acowork_core::error::Result<u64> {
        Ok(0)
    }
}

struct ProbeTool(&'static str);

#[async_trait]
impl Tool for ProbeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.0.to_string(),
            description: "probe".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}}),
        }
    }
    async fn execute(
        &self,
        _p: Value,
        _w: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        Ok(ToolResult {
            ok: true,
            content: format!("<{} ran>", self.0),
            content_parts: None,
            error: None,
            token_usage: None,
        })
    }
}

// ── harness ─────────────────────────────────────────────────────────────

fn approval() -> Arc<dyn ToolApproval> {
    Arc::new(RefuseGated::new(
        ShellApprovalThreshold::Low,
        Arc::new(ShellRiskRules::default()),
    ))
}

fn host_with(
    session: &str,
    provider: Arc<dyn Provider>,
    tools: Vec<Arc<dyn Tool>>,
) -> Arc<SubagentHost> {
    Arc::new(SubagentHost {
        provider,
        model: "test-model".to_string(),
        provider_label: "scripted".to_string(),
        tools,
        approval: approval(),
        agent_id: "agent-e2e".to_string(),
        session_id: session.to_string(),
        work_dir: None,
        chat_session_id: None,
        initiator: None,
        tool_timeout_ms: Some(10_000),
        supports_image_input: false,
        context_window: Some(200_000),
    })
}

fn tools(names: &[&'static str]) -> Vec<Arc<dyn Tool>> {
    names
        .iter()
        .map(|n| Arc::new(ProbeTool(n)) as Arc<dyn Tool>)
        .collect()
}

fn manager_with(
    session: &str,
    provider: Arc<dyn Provider>,
    tools: Vec<Arc<dyn Tool>>,
) -> Arc<SubagentJobManager> {
    let manager = Arc::new(SubagentJobManager::new());
    manager.register_host(session, host_with(session, provider, tools));
    manager
}

fn request(session: &str, prompt: &str, tools: &[&str]) -> SpawnRequest {
    SpawnRequest {
        session_id: session.to_string(),
        prompt: prompt.to_string(),
        tools: tools.iter().map(|t| t.to_string()).collect(),
        model: None,
        limits: SubagentLimits::default(),
    }
}

/// Poll the registry until the job is terminal.
///
/// Bounded by both a wall deadline and an iteration count, because under
/// `start_paused` the std `Instant` clock does not advance and a deadline check
/// alone would never expire.
async fn wait_terminal(
    manager: &SubagentJobManager,
    session: &str,
    job_id: &str,
    within: Duration,
) -> SubagentJobView {
    let deadline = Instant::now() + within;
    for _ in 0..20_000 {
        if let Some(view) = manager.result(session, job_id)
            && view.state.is_terminal()
        {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "job {job_id} did not reach a terminal state within {within:?} (last state={:?})",
            manager.result(session, job_id).map(|v| v.state.as_str())
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!(
        "job {job_id} never became terminal (poll limit; last state={:?})",
        manager.result(session, job_id).map(|v| v.state.as_str())
    );
}

fn ctx(session: &str) -> ToolContext {
    ToolContext {
        session_id: Some(session.to_string()),
        ..Default::default()
    }
}

// ── case 1: spawn → visible → terminal → outcome → notice ───────────────

#[tokio::test]
async fn case1_spawn_status_terminal_outcome_and_notice() {
    // turn 1: call `probe`; turn 2: answer.
    let provider = Arc::new(Scripted::new(vec![
        Step::Call("probe", "{}"),
        Step::Say("the answer is 42"),
    ]));
    let manager = manager_with(SESSION, provider.clone(), tools(&["probe"]));

    let spawn = SubagentSpawnTool::new(Arc::clone(&manager))
        .execute_with_context(
            serde_json::json!({"prompt": "count the things", "tools": ["probe"]}),
            &ctx(SESSION),
        )
        .await
        .unwrap();
    assert!(spawn.ok, "spawn must succeed, got {:?}", spawn.error);
    assert!(
        spawn.content.starts_with("job_id=sa-1 state=running"),
        "spawn must return an id immediately in `running`, got:\n{}",
        spawn.content
    );
    assert!(
        spawn.content.contains("guards=[max_turns=500"),
        "spawn must echo the guards it runs under, got:\n{}",
        spawn.content
    );

    // The job is visible while it is still running (no permit issued yet, so
    // the provider is definitely blocked).
    let status = SubagentControlTool::new(Arc::clone(&manager))
        .execute_with_context(serde_json::json!({"action": "status"}), &ctx(SESSION))
        .await
        .unwrap();
    assert!(
        status.content.contains("job_id=sa-1 state=running")
            && status.content.contains("task: count the things"),
        "status must list the running job with its one-line task, got:\n{}",
        status.content
    );

    // Let turn 1 run and the tool execute, then let turn 2 answer.
    provider.gate.add_permits(2);
    let view = wait_terminal(&manager, SESSION, "sa-1", Duration::from_secs(10)).await;
    assert_eq!(view.state, SubagentState::Completed, "job must complete");
    assert_eq!(
        view.result.as_deref(),
        Some("the answer is 42"),
        "outcome text must be the model's answer"
    );
    assert_eq!(view.turns, 2, "one tool turn + one answering turn");
    assert_eq!(
        view.spent_tokens, 120,
        "spend is summed over turns (tool turn 20 + answering turn 100)"
    );
    assert!(view.elapsed_ms < 60_000, "elapsed_ms is derived and sane: {}", view.elapsed_ms);

    // The tool really ran: its output was fed back in the *second* request.
    {
        let requests = provider.seen.lock().unwrap();
        assert_eq!(requests.len(), 2, "runner must drive provider→tool→provider");
        assert!(requests[0].tools.is_some(), "work turns must offer the tool specs");
        let fed_back = format!("{:?}", requests[1].messages);
        assert!(
            fed_back.contains("<probe ran>"),
            "the tool's real output must be fed back, messages were:\n{fed_back}"
        );
        assert!(
            fed_back.contains("You are a subagent"),
            "the frozen platform layer must be the system message, messages were:\n{fed_back}"
        );
    }

    // action=result reads the same text back.
    let by_id = SubagentControlTool::new(Arc::clone(&manager))
        .execute_with_context(
            serde_json::json!({"action": "result", "job_id": "sa-1"}),
            &ctx(SESSION),
        )
        .await
        .unwrap();
    assert!(
        by_id.content.contains("state=completed")
            && by_id.content.contains("--- result ---\nthe answer is 42"),
        "action=result must return the text, got:\n{}",
        by_id.content
    );

    // Exactly one notice, labelled finished, delivered exactly once.
    assert!(manager.has_pending_notices(SESSION), "a completion notice must be queued");
    let notices = manager.take_notices(SESSION);
    assert_eq!(notices.len(), 1, "exactly one notice per job");
    assert_eq!(notices[0].job_id, "sa-1");
    assert_eq!(notices[0].state, SubagentState::Completed);
    assert_eq!(notices[0].provider, "scripted", "the notice must name the provider");
    let text = notices[0].format_text();
    assert!(
        text.starts_with("[subagent finished] job_id=sa-1 state=completed turns=2 tokens=120"),
        "notice header must carry job/state/turns/tokens, got:\n{text}"
    );
    assert!(
        text.contains("\n--- result ---\nthe answer is 42"),
        "notice must carry the result, got:\n{text}"
    );
    assert!(
        manager.take_notices(SESSION).is_empty(),
        "the notice must be delivered exactly once (never re-injected)"
    );
}

// ── case 2: the concurrency cap is enforced, nothing is queued ──────────

#[tokio::test]
async fn case2_concurrency_limit_is_respected_and_not_queued() {
    let provider = Arc::new(Scripted::new(vec![Step::Say("late")]));
    let manager = manager_with(SESSION, provider.clone(), tools(&["probe"]));

    for i in 1..=MAX_CONCURRENT_JOBS {
        let view = manager
            .spawn(request(SESSION, &format!("job {i}"), &[]))
            .unwrap_or_else(|e| {
                panic!("spawn {i} of {MAX_CONCURRENT_JOBS} must succeed: {}", e.message())
            });
        assert_eq!(view.job_id, format!("sa-{i}"));
        assert_eq!(
            view.state,
            SubagentState::Running,
            "a fresh job is running, not queued"
        );
    }
    assert_eq!(
        manager.running_count(),
        MAX_CONCURRENT_JOBS,
        "all {MAX_CONCURRENT_JOBS} jobs must count as running"
    );

    let refused = manager
        .spawn(request(SESSION, "one too many", &[]))
        .expect_err("a spawn over the limit must be refused");
    let msg = refused.message();
    assert!(
        msg.contains(&format!("{MAX_CONCURRENT_JOBS} subagent jobs are already running"))
            && msg.contains("None were queued"),
        "the refusal must be explicit about the limit and that nothing was queued, got:\n{msg}"
    );
    assert_eq!(
        manager.running_count(),
        MAX_CONCURRENT_JOBS,
        "a refused spawn must not add a job"
    );

    // Nothing was allocated for the refusal: the next id is sa-11, not sa-12.
    provider.gate.add_permits(MAX_CONCURRENT_JOBS + 1);
    for i in 1..=MAX_CONCURRENT_JOBS {
        wait_terminal(&manager, SESSION, &format!("sa-{i}"), Duration::from_secs(20)).await;
    }
    assert_eq!(manager.running_count(), 0, "every job reached a terminal state");
    let after = manager
        .spawn(request(SESSION, "after the burst", &[]))
        .unwrap();
    assert_eq!(
        after.job_id,
        format!("sa-{}", MAX_CONCURRENT_JOBS + 1),
        "the refused spawn must not have burned an id"
    );
}

// ── case 3: cancel reaches the runner, is reported, keeps the salvage ───

#[tokio::test]
async fn case3_cancel_stops_the_runner_and_keeps_the_salvage() {
    let provider = Arc::new(Scripted::new(vec![Step::Say("must never be returned")]));
    let manager = manager_with(SESSION, provider, tools(&["probe"]));

    let view = manager.spawn(request(SESSION, "long running task", &[])).unwrap();
    assert_eq!(view.state, SubagentState::Running);

    // The runner is parked in the provider call when the cancel arrives.
    tokio::time::sleep(Duration::from_millis(30)).await;
    manager.cancel_job(&view.job_id);

    let done = wait_terminal(&manager, SESSION, &view.job_id, Duration::from_secs(10)).await;
    assert_eq!(
        done.state,
        SubagentState::Cancelled,
        "cancel must terminate the job as Cancelled, got {:?} / {:?}",
        done.state,
        done.result
    );
    let text = done.result.clone().unwrap_or_default();
    assert!(
        text.contains("[cancelled] cancelled while waiting for the model"),
        "the salvage must name the cancel point, got:\n{text}"
    );
    assert_eq!(
        done.turns, 0,
        "no turn was billed: the job was cancelled before the model answered"
    );

    let notices = manager.take_notices(SESSION);
    assert_eq!(notices.len(), 1, "a cancelled job still reports exactly once");
    assert_eq!(notices[0].state, SubagentState::Cancelled);
    assert!(
        notices[0].format_text().starts_with("[subagent stopped early]"),
        "a cancelled result must not read as a finished one, got:\n{}",
        notices[0].format_text()
    );

    // Documented contract: the record (and its result) survives the cancel.
    assert!(
        manager.result(SESSION, &view.job_id).is_some(),
        "a cancelled job's record must stay readable"
    );
}

// ── case 4a: forget_session must not leak a late completion notice ─────

/// `forget_session` removes the session's `pending` queue and the host
/// snapshot, but the job's runner is a detached task that keeps going and calls
/// `complete()` afterwards, which pushes a notice back into a queue for a
/// session that no longer exists. Split out from case 4b so each defect gets
/// its own evidence.
#[tokio::test]
async fn case4a_forget_session_swallows_a_late_completion_notice() {
    let provider = Arc::new(Scripted::new(vec![Step::Say("completion that arrives too late")]));
    let manager = manager_with(SESSION, provider.clone(), tools(&["probe"]));

    manager
        .spawn(request(SESSION, "work for a dead session", &[]))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    manager.forget_session(SESSION);

    // The runner is a detached task holding its own host snapshot, so it still
    // finishes AFTER the session is gone. Its record is reclaimed with the
    // session (case 4b), which means the manager is no longer where that late
    // finish is observed. What must not happen is a notice queued for nobody:
    // one would sit in `pending` until restart, and a reused session id would
    // hand another session's result to the wrong reader.
    provider.gate.add_permits(1);
    tokio::time::sleep(Duration::from_millis(500)).await;

    let leaked = manager.take_notices(SESSION);
    assert!(
        leaked.is_empty() && !manager.has_pending_notices(SESSION),
        "a job that finishes after forget_session queued {} notice(s) for a session that no          longer exists (job={:?})",
        leaked.len(),
        leaked.first().map(|n| n.job_id.clone())
    );
}

// ── case 4b: forget_session must reclaim the job records ───────────────

#[tokio::test]
async fn case4b_forget_session_reclaims_the_job_records() {
    let provider = Arc::new(Scripted::new(vec![Step::Say("never observed")]));
    let manager = manager_with(SESSION, provider.clone(), tools(&["probe"]));

    manager
        .spawn(request(SESSION, "work for a dead session", &[]))
        .unwrap();
    manager.forget_session(SESSION);
    // The cascade already cancelled the runner; give it time to end. Its record
    // is reclaimed below, so the manager cannot be asked for its state.
    provider.gate.add_permits(1);
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Reclamation: the record must go with the session.
    let leftovers = manager.status(SESSION, None);
    assert!(
        leftovers.is_empty(),
        "DEFECT (jobs.rs:653 forget_session): the job record was NOT reclaimed — {} record(s) left          ({:?}). `Inner::jobs` and `Inner::by_session` are never pruned, so every forgotten session          permanently retains its prompts plus up to 32 KB of result per job for the agent's          lifetime, and a reused session id would resurrect a dead job.",
        leftovers.len(),
        leftovers
            .iter()
            .map(|v| (v.job_id.clone(), v.state.as_str()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        manager.running_count(),
        0,
        "a forgotten session must not keep counting against the concurrency cap"
    );

    // The host snapshot IS gone, so nothing can be spawned for it.
    let refused = manager
        .spawn(request(SESSION, "after forget", &[]))
        .expect_err("after forget_session there is no host to spawn from");
    assert!(
        refused.message().contains("no host session context"),
        "the refusal must explain the host is gone, got:
{}",
        refused.message()
    );
}

// ── case 5: the turn guard aborts a runaway job, keeping the remains ────

#[tokio::test]
async fn case5_turn_budget_aborts_the_job_with_the_remains() {
    let manager = manager_with(
        SESSION,
        Arc::new(AlwaysToolCall { seen: recorder() }),
        tools(&["probe"]),
    );
    let mut req = request(SESSION, "runaway task", &["probe"]);
    req.limits = SubagentLimits {
        max_turns: 1,
        ..SubagentLimits::default()
    };
    let view = manager.spawn(req).unwrap();

    let done = wait_terminal(&manager, SESSION, &view.job_id, Duration::from_secs(10)).await;
    assert_eq!(
        done.state,
        SubagentState::HardKilled,
        "a job that exhausts the turn guard must be HardKilled, not Completed (result: {:?})",
        done.result
    );
    let text = done.result.clone().unwrap_or_default();
    assert!(
        text.starts_with("[incomplete] max_turns=1 exhausted"),
        "the abort reason must lead the result, got:\n{text}"
    );
    assert!(
        text.contains("- probe: <probe ran>"),
        "the remains must carry the last tool results, got:\n{text}"
    );
    assert!(
        text.contains("guards: max_turns=1"),
        "the result must quote the guards it ran under, got:\n{text}"
    );
    assert!(done.turns >= 1, "the aborted turn is still billed");
    assert_eq!(done.spent_tokens, 20, "the spend is the one billed turn");

    let notices = manager.take_notices(SESSION);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].state, SubagentState::HardKilled);
    assert!(
        notices[0].format_text().starts_with("[subagent stopped early]"),
        "an aborted result must be labelled incomplete for the host, got:\n{}",
        notices[0].format_text()
    );
}

// ── case 6: the soft landing withdraws tools instead of raising the cap ─

#[tokio::test]
async fn case6_soft_landing_withdraws_tools_and_lets_the_job_answer() {
    // Always calls a tool while tools are offered; answers when they are not.
    struct ToolUntilNoTools {
        seen: Recorder,
    }
    #[async_trait]
    impl Provider for ToolUntilNoTools {
        fn name(&self) -> &str {
            "scripted-tool-until-no-tools"
        }
        async fn chat(&self, request: ChatRequest) -> acowork_core::error::Result<ChatResponse> {
            let offered = request.tools.is_some();
            self.seen.lock().unwrap().push(request);
            Ok(if offered {
                tool_call("call-x", "probe", "{}")
            } else {
                answer("soft landed", 30)
            })
        }
        async fn chat_stream(
            &self,
            _r: ChatRequest,
        ) -> acowork_core::error::Result<Box<dyn futures_core::Stream<Item = StreamEvent> + Send>>
        {
            no_stream()
        }
        async fn chat_token_count(&self, _m: &[ChatMessage]) -> acowork_core::error::Result<u64> {
            Ok(0)
        }
    }

    let provider = Arc::new(ToolUntilNoTools { seen: recorder() });
    let manager = manager_with(SESSION, provider.clone(), tools(&["probe"]));
    let mut req = request(SESSION, "budget-limited task", &["probe"]);
    req.limits = SubagentLimits {
        max_turns: 3,
        ..SubagentLimits::default()
    };
    let view = manager.spawn(req).unwrap();

    let done = wait_terminal(&manager, SESSION, &view.job_id, Duration::from_secs(10)).await;
    assert_eq!(
        done.state,
        SubagentState::Completed,
        "hitting the work budget must LAND, not die: state={:?} result={:?}",
        done.state,
        done.result
    );
    assert_eq!(done.result.as_deref(), Some("soft landed"));
    assert_eq!(done.turns, 3, "2 work turns + 1 soft-landing answer");

    let requests = provider.seen.lock().unwrap();
    assert!(requests[0].tools.is_some(), "work turns are offered tools");
    assert!(requests[1].tools.is_some(), "work turns are offered tools");
    assert!(
        requests[2].tools.is_none(),
        "the soft-landing turn must send no tools — that is what makes it a landing"
    );
    assert!(
        format!("{:?}", requests[2].messages).contains("budget notice"),
        "the soft-landing turn must carry the budget-notice instruction"
    );
}

// ── case 7: the wall clock aborts a job whose provider never answers ────

#[tokio::test(start_paused = true)]
async fn case7_wall_clock_aborts_a_job_that_never_gets_an_answer() {
    let manager = manager_with(SESSION, Arc::new(NeverAnswers), vec![]);
    let mut req = request(SESSION, "hangs forever", &[]);
    req.limits = SubagentLimits {
        wall_clock_ms: 1_000,
        ..SubagentLimits::default()
    };
    let view = manager.spawn(req).unwrap();

    let done = wait_terminal(&manager, SESSION, &view.job_id, Duration::from_secs(30)).await;
    assert_eq!(done.state, SubagentState::HardKilled, "a hung job must be hard-killed");
    let text = done.result.clone().unwrap_or_default();
    assert!(
        text.contains("hard wall clock"),
        "the reason must name the wall clock, got:\n{text}"
    );
    assert!(
        text.contains("No assistant text and no tool output were produced"),
        "an empty kill must say so instead of returning an empty result, got:\n{text}"
    );
    assert_eq!(done.turns, 0, "nothing was billed");
}

// ── case 8: a gated tool call is refused inside the job, not run ───────

#[tokio::test]
async fn case8_gated_tool_call_is_refused_inside_the_job_not_run_silently() {
    let provider = Arc::new(Scripted::new(vec![
        Step::Call("shell", r#"{"command":"rm -rf /"}"#),
        Step::Say("reported"),
    ]));
    let manager = manager_with(SESSION, provider.clone(), tools(&["shell"]));
    let view = manager
        .spawn(request(SESSION, "try something gated", &["shell"]))
        .unwrap();
    provider.gate.add_permits(2);
    let done = wait_terminal(&manager, SESSION, &view.job_id, Duration::from_secs(10)).await;
    assert_eq!(done.state, SubagentState::Completed);

    let requests = provider.seen.lock().unwrap();
    let fed_back = format!("{:?}", requests[1].messages);
    assert!(
        fed_back.contains("needs human approval"),
        "a gated call must come back as an explicit refusal, got:\n{fed_back}"
    );
    assert!(
        !fed_back.contains("<shell ran>"),
        "a gated call must NOT have executed, got:\n{fed_back}"
    );
}

// ── case 9: tool-schema parsing and refusals at the tool boundary ──────

#[tokio::test]
async fn case9_spawn_argument_validation() {
    let manager = manager_with(
        SESSION,
        Arc::new(Scripted::new(vec![Step::Say("ok")])),
        tools(&["probe", "file_read"]),
    );
    let tool = SubagentSpawnTool::new(Arc::clone(&manager));
    let spec = SubagentSpawnTool::spec_value();

    assert_eq!(
        spec.input_schema["required"],
        serde_json::json!(["prompt", "tools"]),
        "the schema the model sees must require prompt+tools"
    );
    assert!(
        spec.input_schema["properties"].get("limits").is_none(),
        "the guards must not be a model-settable argument"
    );
    assert!(
        serde_json::to_value(&spec).unwrap().get("parameters").is_some(),
        "the spec must serialize its schema as `parameters` (provider wire format)"
    );

    let missing_tools = tool
        .execute_with_context(serde_json::json!({"prompt": "x"}), &ctx(SESSION))
        .await
        .unwrap();
    assert!(!missing_tools.ok, "a spawn without `tools` must be refused");
    assert!(
        missing_tools.error.as_deref().unwrap_or("").contains("`tools` is required"),
        "got {:?}",
        missing_tools.error
    );

    let forbidden = tool
        .execute_with_context(
            serde_json::json!({"prompt": "x", "tools": ["subagent_spawn"]}),
            &ctx(SESSION),
        )
        .await
        .unwrap();
    assert!(
        forbidden.error.as_deref().unwrap_or("").contains("forbidden"),
        "a forbidden tool must be refused by name, got {:?}",
        forbidden.error
    );

    let unknown = tool
        .execute_with_context(serde_json::json!({"prompt": "x", "tools": ["nope"]}), &ctx(SESSION))
        .await
        .unwrap();
    let unknown_msg = unknown.error.unwrap_or_default();
    assert!(
        unknown_msg.contains("not available")
            && unknown_msg.contains("probe")
            && unknown_msg.contains("file_read"),
        "an unknown tool must refuse and list what IS available, got:\n{unknown_msg}"
    );

    let too_long = tool
        .execute_with_context(
            serde_json::json!({"prompt": "x".repeat(MAX_PROMPT_CHARS + 1), "tools": []}),
            &ctx(SESSION),
        )
        .await
        .unwrap();
    assert!(
        too_long
            .error
            .as_deref()
            .unwrap_or("")
            .contains(&format!("over the {MAX_PROMPT_CHARS} char limit")),
        "an oversized prompt must be refused quoting its size, got {:?}",
        too_long.error
    );

    let empty = tool
        .execute_with_context(serde_json::json!({"prompt": "   ", "tools": []}), &ctx(SESSION))
        .await
        .unwrap();
    assert!(
        empty.error.as_deref().unwrap_or("").contains("prompt is empty"),
        "an empty prompt must be refused, got {:?}",
        empty.error
    );

    let no_session = tool
        .execute_with_context(
            serde_json::json!({"prompt": "x", "tools": []}),
            &ToolContext::default(),
        )
        .await
        .unwrap();
    assert!(
        no_session.error.as_deref().unwrap_or("").contains("no session id"),
        "a call without a ToolContext must be refused, not guessed; got {:?}",
        no_session.error
    );

    assert_eq!(
        manager.running_count(),
        0,
        "every refusal above must happen BEFORE an id is allocated (no job may exist)"
    );
}

// ── case 9b: the cap must hold when the spawns are concurrent ──────────

/// `execute_tools_parallel` spawns every tool call of one round as its own
/// task, so N `subagent_spawn` calls in one round are N concurrent `spawn()`.
/// `spawn()` counts (`running_count()`) and inserts under **two separate** lock
/// acquisitions, so the documented "a spawn over the limit is refused, not
/// queued" holds only when the spawns are serialized.
///
/// Inherently racy by nature: a pass here means the window was not hit in this
/// run, not that the hole is closed.
#[test]
fn case9b_concurrent_spawns_must_not_exceed_the_cap() {
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(8)
            .enable_all()
            .build()
            .unwrap(),
    );
    let manager = Arc::new(SubagentJobManager::new());
    manager.register_host(
        SESSION,
        host_with(SESSION, Arc::new(NeverAnswers), tools(&["probe"])),
    );

    const CALLS: usize = 32;
    let barrier = Arc::new(std::sync::Barrier::new(CALLS));
    let handles: Vec<_> = (0..CALLS)
        .map(|i| {
            let manager = Arc::clone(&manager);
            let barrier = Arc::clone(&barrier);
            let runtime = Arc::clone(&runtime);
            std::thread::spawn(move || {
                let _guard = runtime.enter();
                barrier.wait();
                manager
                    .spawn(request(SESSION, &format!("burst {i}"), &[]))
                    .is_ok()
            })
        })
        .collect();
    let accepted = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|ok| *ok)
        .count();
    let running = manager.running_count();

    manager.cancel_session(SESSION);
    assert!(
        accepted <= MAX_CONCURRENT_JOBS,
        "DEFECT (jobs.rs spawn()): the concurrency cap is a TOCTOU race — {accepted} of {CALLS} \
         concurrent spawns were accepted against a limit of {MAX_CONCURRENT_JOBS} (running_count() \
         and jobs.insert() take the `jobs` lock in two separate acquisitions; \
         execute_tools_parallel issues them in parallel)"
    );
    assert!(
        running <= MAX_CONCURRENT_JOBS,
        "DEFECT: {running} jobs counted as running against a limit of {MAX_CONCURRENT_JOBS}"
    );
}

// ── case 10: session scoping + the Pending-strip projection ────────────

#[tokio::test]
async fn case10_jobs_are_session_scoped_and_projected_for_the_pending_strip() {
    let provider_a = Arc::new(Scripted::new(vec![Step::Say("a")]));
    let provider_b = Arc::new(Scripted::new(vec![Step::Say("b")]));
    let manager = manager_with("sess-a", provider_a.clone(), tools(&["probe"]));
    manager.register_host("sess-b", host_with("sess-b", provider_b, tools(&["probe"])));

    let from_a = manager.spawn(request("sess-a", "task of A", &[])).unwrap();
    let from_b = manager.spawn(request("sess-b", "task of B", &[])).unwrap();
    assert_eq!(manager.running_count(), 2);

    assert!(
        manager.result("sess-b", &from_a.job_id).is_none(),
        "session B must not be able to read session A's job"
    );
    let listed_a: Vec<String> = manager
        .status("sess-a", None)
        .into_iter()
        .map(|v| v.job_id)
        .collect();
    assert_eq!(
        listed_a,
        vec![from_a.job_id.clone()],
        "status must be scoped to its own session"
    );

    // The wire projection the Desktop Pending strip reads.
    let proto = manager.list_running_proto("sess-a");
    assert_eq!(proto.len(), 1, "only the running job of this session is projected");
    assert_eq!(proto[0].job_id, from_a.job_id);
    assert_eq!(proto[0].task, "task of A", "the chip shows the one-line task");
    assert_eq!(proto[0].prompt, "task of A", "the chip can open on the full prompt");
    assert_eq!(proto[0].model, "test-model");
    assert!(proto[0].started_at_ms > 0, "the strip derives elapsed from started_at_ms");

    // Host Stop cascades to this session's jobs only.
    manager.cancel_session("sess-a");
    let done_a = wait_terminal(&manager, "sess-a", &from_a.job_id, Duration::from_secs(10)).await;
    assert_eq!(done_a.state, SubagentState::Cancelled, "Stop must cancel this session's job");
    let still_b = manager
        .result("sess-b", &from_b.job_id)
        .expect("B's job stays readable");
    assert_eq!(
        still_b.state,
        SubagentState::Running,
        "cancelling session A must not cancel session B's job"
    );
    assert!(
        manager.list_running_proto("sess-a").is_empty(),
        "a terminal job must leave the Pending strip"
    );
    assert_eq!(
        manager.list_running_proto("sess-b").len(),
        1,
        "B's job is still on B's strip"
    );
}
// ── case 11: the 32 KB result cap is byte-accurate and split head/tail ──

#[tokio::test]
async fn case11_result_cap_is_enforced_and_keeps_the_tail() {
    // A result far over MAX_RESULT_BYTES, non-ASCII at the cut boundary.
    let head = "HEAD-MARKER ";
    let tail = " TAIL-MARKER";
    let filler = "汉".repeat(20_000); // 60 KB of 3-byte chars
    let body = format!("{head}{filler}{tail}");
    assert!(body.len() > 32 * 1024);

    let provider = Arc::new(Scripted::new(vec![Step::Say(Box::leak(
        body.into_boxed_str(),
    ))]));
    let manager = manager_with(SESSION, provider.clone(), vec![]);
    let view = manager.spawn(request(SESSION, "big result", &[])).unwrap();
    provider.gate.add_permits(1);
    let done = wait_terminal(&manager, SESSION, &view.job_id, Duration::from_secs(10)).await;
    assert_eq!(done.state, SubagentState::Completed);

    let result = done.result.expect("a completed job carries its result");
    assert!(
        result.len() < 33 * 1024,
        "the 32 KB cap must bound what the host pays for, got {} bytes",
        result.len()
    );
    assert!(
        result.contains("bytes omitted"),
        "a capped result must say what it dropped, got the tail: {}",
        &result[result.len().saturating_sub(200)..]
    );
    assert!(
        result.starts_with(head),
        "the head must survive the cap (it was: {:?})",
        &result[..40.min(result.len())]
    );
    assert!(
        result.ends_with(tail),
        "the tail must survive the cap — that is where build/test conclusions live, got: {:?}",
        &result[result.len().saturating_sub(40)..]
    );
    assert!(
        std::str::from_utf8(result.as_bytes()).is_ok(),
        "the cut must land on a char boundary (valid UTF-8)"
    );
}

// ── case 12: an unresolvable tool or a provider error is not a lost job ─

#[tokio::test]
async fn case12_provider_error_fails_the_job_with_a_readable_result() {
    struct Failing;
    #[async_trait]
    impl Provider for Failing {
        fn name(&self) -> &str {
            "scripted-failing"
        }
        async fn chat(&self, _r: ChatRequest) -> acowork_core::error::Result<ChatResponse> {
            Err(acowork_core::error::AcoworkError::Provider(
                acowork_core::providers::ProviderError::server_error(
                    "upstream said 503".to_string(),
                ),
            ))
        }
        async fn chat_stream(
            &self,
            _r: ChatRequest,
        ) -> acowork_core::error::Result<Box<dyn futures_core::Stream<Item = StreamEvent> + Send>>
        {
            no_stream()
        }
        async fn chat_token_count(&self, _m: &[ChatMessage]) -> acowork_core::error::Result<u64> {
            Ok(0)
        }
    }

    let manager = manager_with(SESSION, Arc::new(Failing), vec![]);
    let view = manager.spawn(request(SESSION, "will fail", &[])).unwrap();
    let done = wait_terminal(&manager, SESSION, &view.job_id, Duration::from_secs(10)).await;
    assert_eq!(
        done.state,
        SubagentState::HardKilled,
        "a provider error must end the job (as a readable result), not leave it Running"
    );
    let text = done.result.clone().unwrap_or_default();
    assert!(
        text.contains("provider error:") && text.contains("503"),
        "the provider's message must reach the host, got:\n{text}"
    );
    let notices = manager.take_notices(SESSION);
    assert_eq!(notices.len(), 1, "a failed job still reports once");
    assert!(notices[0].format_text().starts_with("[subagent stopped early]"));
    assert_eq!(
        manager.running_count(),
        0,
        "a failed job must not keep occupying a concurrency slot"
    );
}

// ── case 13: an approval that never answers must not outlive the budget ─

/// `runner::dispatch` awaits `host.approval.check_call(...)` with **no**
/// timeout, racing only the job's own `cancel_rx`. A job that reaches a gated
/// tool therefore outlives both its wall clock and its hard deadline while
/// holding a concurrency slot. This test pins the contract a fix must satisfy.
#[tokio::test(start_paused = true)]
async fn case13_approval_that_never_answers_must_not_outlive_the_wall_clock() {
    struct NeverAnswersApproval;
    #[async_trait]
    impl ToolApproval for NeverAnswersApproval {
        async fn check_call(
            &self,
            _tool: &str,
            _args: &str,
            _id: &str,
            _cancel: &mut tokio::sync::watch::Receiver<bool>,
        ) -> Option<String> {
            futures_util::future::pending::<()>().await;
            unreachable!()
        }
    }

    let provider = Arc::new(Scripted::new(vec![
        Step::Call("shell", r#"{"command":"git push"}"#),
        Step::Say("never reached"),
    ]));
    let manager = Arc::new(SubagentJobManager::new());
    manager.register_host(
        SESSION,
        Arc::new(SubagentHost {
            provider: provider.clone(),
            model: "test-model".to_string(),
            provider_label: "scripted".to_string(),
            tools: tools(&["shell"]),
            approval: Arc::new(NeverAnswersApproval),
            agent_id: "agent-e2e".to_string(),
            session_id: SESSION.to_string(),
            work_dir: None,
            chat_session_id: None,
            initiator: None,
            tool_timeout_ms: Some(10_000),
            supports_image_input: false,
            context_window: Some(200_000),
        }),
    );

    let mut req = request(SESSION, "asks for approval nobody will give", &["shell"]);
    req.limits = SubagentLimits {
        wall_clock_ms: 1_000,
        ..SubagentLimits::default()
    };
    let view = manager.spawn(req).unwrap();
    provider.gate.add_permits(2);

    // Bounded observation, not `wait_terminal`: the point is that the job does
    // NOT terminate, so the assertion below must be the one that fires.
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let observed = manager
        .result(SESSION, &view.job_id)
        .expect("the job record exists")
        .state;
    manager.cancel_job(&view.job_id);
    assert_eq!(
        observed,
        SubagentState::HardKilled,
        "DEFECT (runner.rs:229-239 dispatch): the approval wait is not bounded by the wall clock —  \
         the job stayed in state {:?} past wall_clock_ms=1000 + grace, holding one of the \
         {MAX_CONCURRENT_JOBS} concurrency slots until a human (who does not exist) or a Stop \
         arrives. Only `cancel_rx` can interrupt `host.approval.check_call(...).await`.",
        observed
    );
}
