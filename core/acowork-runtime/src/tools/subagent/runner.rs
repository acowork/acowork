//! One subagent job's execution loop — the **business layer** of the feature.
//!
//! Contract: take a job record and a host snapshot, drive `provider → tools →
//! provider` until the job ends, and return what it produced. Session queues,
//! wake callbacks and the notice text belong to [`super::jobs`]; the tools
//! belong to the host pool and are dispatched through the **same**
//! `execute_single_tool_output` the agent loop uses, so argument recovery,
//! output bounding and per-call decoration cannot drift between foreground and
//! background execution.
//!
//! Budget (design §6) — the ceiling is hard, but hitting it must not waste the
//! work already done:
//!
//! 1. **soft landing**: the work budget is `max_tokens − reserve` and
//!    `max_turns − 1`; when it is reached the ceiling is *not* raised — tools
//!    are withdrawn and the model must answer in the required format;
//! 2. **hard kill keeps the remains**: wall clock (plus a fixed grace) or a
//!    provider error ends the job with the last assistant text, the last few
//!    tool results and the spend, never with an empty result;
//! 3. the reason, the spend and the limits travel back in the notice so the
//!    host can decide to re-run with a bigger budget or split the task.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acowork_core::providers::traits::{ChatMessage, ChatRequest, MessageRole, ToolCall};
use acowork_core::tools::traits::{ImageReadBudget, Tool, ToolContext};
use serde_json::Value;

use super::SubagentHost;
use super::jobs::{
    JobEntry, JobProgress, PROGRESS_TEXT_CHARS, PROGRESS_TOOLS, SubagentLimits, SubagentOutcome,
    SubagentState, WALL_CLOCK_GRACE_MS, one_line,
};
use super::prompt::SOFT_LANDING_INSTRUCTION;

/// How many recent tool results a hard-killed job carries back.
const REMAINS_TOOL_RESULTS: usize = 5;
/// Bytes kept from each end of a salvaged tool result.
const REMAINS_HEAD_CHARS: usize = 600;
const REMAINS_TAIL_CHARS: usize = 200;
/// Room reserved for the "[... N bytes omitted ...]" marker when the result is
/// capped.
const RESULT_MARKER_BUDGET_BYTES: usize = 64;
/// Share of `MAX_RESULT_BYTES` kept from the head; the tail keeps the rest.
const RESULT_HEAD_SHARE: usize = 3;

/// Rough chars-per-token used only when a provider reports no usage at all —
/// without it a `usage`-less provider would run with an infinite budget.
const CHARS_PER_TOKEN_ESTIMATE: usize = 4;

/// Everything that outlives a single turn of the job.
struct LoopState {
    messages: Vec<ChatMessage>,
    spent_tokens: u64,
    turns: u32,
    last_text: String,
    /// Ring of `(tool_name, text)` for the hard-kill remains.
    recent_tools: VecDeque<(String, String)>,
}

/// Run one job to a terminal state. Never panics on provider/tool failure: a
/// failure becomes a result the host can read.
pub(crate) async fn run(
    job: Arc<JobEntry>,
    host: Arc<SubagentHost>,
    tools: Vec<Arc<dyn Tool>>,
    specs: Vec<Value>,
) -> SubagentOutcome {
    let limits = job.limits;
    let start = Instant::now();
    let wall = Duration::from_millis(limits.wall_clock_ms);
    let hard_deadline = wall + Duration::from_millis(WALL_CLOCK_GRACE_MS);
    let mut cancel_rx = job.cancel_rx.clone();
    // One image budget for the whole job: it exists to stop one *context* from
    // filling with base64, and a job is one context.
    let image_budget = Arc::new(Mutex::new(ImageReadBudget {
        images: 0,
        base64_bytes: 0,
    }));

    let mut st = LoopState {
        messages: vec![
            ChatMessage {
                role: MessageRole::System,
                content: super::prompt::system_prompt(),
                ..Default::default()
            },
            ChatMessage::user(job.prompt.clone()),
        ],
        spent_tokens: 0,
        turns: 0,
        last_text: String::new(),
        recent_tools: VecDeque::new(),
    };

    let mut soft_landing = false;
    loop {
        if *cancel_rx.borrow() || job.is_cancel_requested() {
            return cancelled_outcome(&st, "cancelled before the job finished");
        }
        let elapsed = start.elapsed();
        if limits.max_turns > 0 && st.turns >= limits.max_turns {
            return hard_kill(
                &st,
                limits,
                &format!("max_turns={} exhausted", limits.max_turns),
            );
        }
        if elapsed >= hard_deadline {
            return hard_kill(
                &st,
                limits,
                &format!(
                    "wall clock exhausted ({}ms + {}ms grace)",
                    limits.wall_clock_ms, WALL_CLOCK_GRACE_MS
                ),
            );
        }
        if !soft_landing
            && (st.spent_tokens >= limits.work_tokens()
                || st.turns >= limits.work_turns()
                || elapsed >= wall)
        {
            soft_landing = true;
            tracing::info!(
                job_id = %job.id,
                spent_tokens = st.spent_tokens,
                turns = st.turns,
                "subagent: work budget reached, asking for the conclusion (soft landing)"
            );
            st.messages.push(ChatMessage::user(SOFT_LANDING_INSTRUCTION));
        }

        let request = ChatRequest {
            model: job.model.clone(),
            messages: st.messages.clone(),
            temperature: None,
            max_tokens: None,
            // Withdrawing the tools is what makes the soft landing a landing.
            // An empty `tools` array is not the same as "no tools" on the wire
            // (some providers reject an empty array), so it is sent as `None`.
            tools: if soft_landing || specs.is_empty() {
                None
            } else {
                Some(specs.clone())
            },
            reasoning_effort: None,
            thinking_mode: None,
        };

        let remaining = hard_deadline.saturating_sub(elapsed);
        let response = tokio::select! {
            res = tokio::time::timeout(remaining.max(Duration::from_millis(1)), host.provider.chat(request)) => res,
            _ = cancel_rx.wait_for(|c| *c) => {
                return cancelled_outcome(&st, "cancelled while waiting for the model");
            }
        };
        let response = match response {
            Err(_) => {
                return hard_kill(&st, limits, "provider call exceeded the hard wall clock");
            }
            Ok(Err(e)) => {
                return hard_kill(&st, limits, &format!("provider error: {e}"));
            }
            Ok(Ok(r)) => r,
        };

        st.turns += 1;
        st.spent_tokens += token_delta(&response, &st.messages);
        if !response.content.trim().is_empty() {
            st.last_text = response.content.clone();
        }

        let calls = response.tool_calls.clone().unwrap_or_default();
        // Publish the turn *before* dispatching it: a host reading `status`
        // while a slow tool runs must see the tool that is running now, not the
        // turn before it.
        job.record_progress(
            st.spent_tokens,
            st.turns,
            response.usage.as_ref().map(|u| u.prompt_tokens).unwrap_or(0),
            JobProgress {
                turn: st.turns,
                tools: calls
                    .iter()
                    .take(PROGRESS_TOOLS)
                    .map(|c| c.function.name.clone())
                    .collect(),
                text: one_line(&response.content, PROGRESS_TEXT_CHARS),
            },
        );
        if calls.is_empty() || soft_landing {
            // A tool call during a soft-landing turn cannot be honoured (no
            // tools were offered); keep whatever text came with it rather than
            // burning the held-back budget on a round trip.
            let text = if response.content.trim().is_empty() {
                std::mem::take(&mut st.last_text)
            } else {
                response.content
            };
            if text.trim().is_empty() {
                return hard_kill(&st, limits, "the model produced no answer");
            }
            return SubagentOutcome {
                state: SubagentState::Completed,
                text: bound_result(&text),
                spent_tokens: st.spent_tokens,
                turns: st.turns,
            };
        }

        st.messages.push(ChatMessage {
            role: MessageRole::Assistant,
            content: response.content.clone(),
            tool_calls: Some(calls.clone()),
            ..Default::default()
        });

        for call in calls {
            let remaining = wall.saturating_sub(start.elapsed());
            let output = dispatch(
                &job,
                &host,
                &tools,
                &call,
                &image_budget,
                &mut cancel_rx,
                remaining,
            )
            .await;
            if let Some(reason) = output.hard_killed {
                return hard_kill(&st, limits, reason);
            }
            if let Some(reason) = output.cancelled {
                return cancelled_outcome(&st, reason);
            }
            push_recent(&mut st.recent_tools, &call.function.name, &output.text);
            st.messages.push(ChatMessage {
                role: MessageRole::Tool,
                content: output.text,
                tool_call_id: Some(call.id.clone()),
                name: Some(call.function.name.clone()),
                ..Default::default()
            });
        }
    }
}

struct DispatchOutput {
    text: String,
    cancelled: Option<&'static str>,
    /// The job's wall clock ran out while this call was blocked. Not a
    /// cancellation: nobody asked the job to stop, it simply has no time left,
    /// so the job ends `HardKilled` with whatever it already produced.
    hard_killed: Option<&'static str>,
}

/// Dispatch one tool call: approval first, then the same executor the agent
/// loop uses.
///
/// Approval is not optional here. A background executor has no human attached,
/// so a gated call must be either approved through the host's live channel or
/// refused with a message — never run unasked, and never waited on forever
/// (design §11).
async fn dispatch(
    _job: &Arc<JobEntry>,
    host: &Arc<SubagentHost>,
    tools: &[Arc<dyn Tool>],
    call: &ToolCall,
    image_budget: &Arc<Mutex<ImageReadBudget>>,
    cancel_rx: &mut tokio::sync::watch::Receiver<bool>,
    // Time left on the job's wall clock.
    remaining: Duration,
) -> DispatchOutput {
    let name = &call.function.name;
    let ctx = ToolContext {
        supports_image_input: host.supports_image_input,
        image_read_budget: Some(Arc::clone(image_budget)),
        work_dir: host.work_dir.clone(),
        // The host session id, deliberately: a tool that starts a background
        // resource (a shell job) must be reachable by the host's Stop cascade.
        session_id: Some(host.session_id.clone()),
        current_user_message: None,
        chat_session_id: host.chat_session_id.clone(),
        initiator: host.initiator.clone(),
        produced_files: Default::default(),
        tool_timeout_ms: host.tool_timeout_ms,
    };

    // The wait is bounded by the **wall clock**, not by wall + grace: grace
    // exists so the model can wrap up work already done, and a job frozen on a
    // prompt nobody answers is producing nothing. Unbounded, it would sit in a
    // concurrency slot forever (10 of them = the whole feature wedged).
    let mut approval_cancel = cancel_rx.clone();
    let decision = tokio::select! {
        decision = host
            .approval
            .check_call(name, &call.function.arguments, &call.id, &mut approval_cancel) =>
            Some(decision),
        _ = cancel_rx.wait_for(|c| *c) => {
            return DispatchOutput {
                text: String::new(),
                cancelled: Some("cancelled while waiting for approval"),
                hard_killed: None,
            };
        }
        _ = tokio::time::sleep(remaining.max(Duration::from_millis(1))) => None,
    };
    let Some(decision) = decision else {
        return DispatchOutput {
            text: String::new(),
            cancelled: None,
            hard_killed: Some("approval wait exceeded the wall clock"),
        };
    };
    if let Some(refusal) = decision {
        return DispatchOutput {
            text: refusal,
            cancelled: None,
            hard_killed: None,
        };
    }

    let output =
        crate::agent::loop_tools::execute_single_tool_output(tools, call, &ctx, None, &host.agent_id)
            .await;
    if *cancel_rx.borrow() {
        return DispatchOutput {
            text: output.content,
            cancelled: Some("cancelled while a tool was running"),
            hard_killed: None,
        };
    }
    // Defence in depth: `resolve_tool_subset` already refused unknown names,
    // but a hallucinated call must surface as an explicit error, not as silence.
    if output.content.starts_with("Unknown tool:") {
        let available: Vec<String> = tools.iter().map(|t| t.name()).collect();
        return DispatchOutput {
            text: format!(
                "Error: tool '{name}' is not available to this subagent. Available tools: {}",
                available.join(", ")
            ),
            cancelled: None,
            hard_killed: None,
        };
    }
    DispatchOutput {
        text: output.content,
        cancelled: None,
        hard_killed: None,
    }
}

fn push_recent(ring: &mut VecDeque<(String, String)>, tool: &str, text: &str) {
    ring.push_back((tool.to_string(), head_tail(text, REMAINS_HEAD_CHARS, REMAINS_TAIL_CHARS)));
    while ring.len() > REMAINS_TOOL_RESULTS {
        ring.pop_front();
    }
}

fn token_delta(response: &acowork_core::providers::traits::ChatResponse, messages: &[ChatMessage]) -> u64 {
    if let Some(usage) = &response.usage
        && usage.total_tokens > 0
    {
        return usage.total_tokens;
    }
    let chars: usize = messages.iter().map(|m| m.content.chars().count()).sum();
    ((chars / CHARS_PER_TOKEN_ESTIMATE) as u64).max(1)
}

fn cancelled_outcome(st: &LoopState, reason: &str) -> SubagentOutcome {
    SubagentOutcome {
        state: SubagentState::Cancelled,
        text: bound_result(&with_remains(&format!("[cancelled] {reason}"), st)),
        spent_tokens: st.spent_tokens,
        turns: st.turns,
    }
}

fn hard_kill(st: &LoopState, limits: SubagentLimits, reason: &str) -> SubagentOutcome {
    let mut text = with_remains(&format!("[incomplete] {reason}"), st);
    // The "what now" line is part of the result on purpose: the host decides
    // how to continue, and it can only decide if it is told that nothing was
    // resumed and that the guards are not something it can re-ask for with a
    // bigger number (they are the runaway thresholds, design §6).
    text.push_str(&format!(
        "

---
spent: {} tokens over {} turns; guards: {}.          Nothing was resumed, and the guards cannot be raised from the tool call — they exist to stop a runaway job, not to pace a normal one. If the task genuinely needs more, split it into smaller jobs.",
        st.spent_tokens,
        st.turns,
        limits.describe()
    ));
    SubagentOutcome {
        state: SubagentState::HardKilled,
        text: bound_result(&text),
        spent_tokens: st.spent_tokens,
        turns: st.turns,
    }
}

/// Salvage text for a job that did not finish: the reason, the spend, the last
/// assistant message and the last few tool results (design §6.2).
fn with_remains(header: &str, st: &LoopState) -> String {
    let mut out = String::from(header);
    out.push_str(&format!(
        "\nspent: {} tokens over {} turns, {} tool results on record",
        st.spent_tokens,
        st.turns,
        st.recent_tools.len()
    ));
    if !st.last_text.trim().is_empty() {
        out.push_str("\n\nlast assistant message:\n");
        out.push_str(&head_tail(&st.last_text, 2000, 500));
    }
    if !st.recent_tools.is_empty() {
        out.push_str("\n\nrecent tool results:");
        for (tool, text) in &st.recent_tools {
            out.push_str(&format!("\n- {tool}: {text}"));
        }
    }
    if st.last_text.trim().is_empty() && st.recent_tools.is_empty() {
        out.push_str("\nNo assistant text and no tool output were produced before the stop.");
    }
    out
}

/// Keep the head and the tail of a long text, marking what was dropped.
///
/// Head and tail, not just the head: build/test output puts the actionable line
/// at the end, which is exactly the part a naive truncation throws away.
fn head_tail(text: &str, head_chars: usize, tail_chars: usize) -> String {
    let total = text.chars().count();
    if total <= head_chars + tail_chars {
        return text.to_string();
    }
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text
        .chars()
        .skip(total.saturating_sub(tail_chars))
        .collect();
    format!(
        "{head}\n[... {} chars omitted ...]\n{tail}",
        total - head_chars - tail_chars
    )
}

/// The single place the 32 KB result cap is applied (design §2).
///
/// Byte-accurate, not char-accurate: the cap exists to bound what the host pays
/// for, and a UTF-8-heavy answer would blow a char-based budget. Splitting at
/// char boundaries keeps the text valid.
fn bound_result(text: &str) -> String {
    if text.len() <= super::MAX_RESULT_BYTES {
        return text.to_string();
    }
    let head_budget = super::MAX_RESULT_BYTES * RESULT_HEAD_SHARE / 4;
    let tail_budget = super::MAX_RESULT_BYTES - head_budget - RESULT_MARKER_BUDGET_BYTES;
    let head = prefix_bytes(text, head_budget);
    let tail = suffix_bytes(text, tail_budget);
    format!(
        "{head}
[... {} bytes omitted ...]
{tail}",
        text.len() - head.len() - tail.len()
    )
}

/// Longest prefix of `text` that is at most `budget` bytes (char boundary safe).
fn prefix_bytes(text: &str, budget: usize) -> &str {
    if text.len() <= budget {
        return text;
    }
    let mut end = budget;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Longest suffix of `text` that is at most `budget` bytes (char boundary safe).
fn suffix_bytes(text: &str, budget: usize) -> &str {
    if text.len() <= budget {
        return text;
    }
    let mut start = text.len() - budget;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::tool_approval::ToolApproval;
    use crate::tools::subagent::SubagentHost;
    use crate::tools::subagent::jobs::{SubagentJobManager, SpawnRequest};
    use acowork_core::providers::traits::{ChatResponse, Provider, StreamEvent, UsageInfo};
    use acowork_core::tools::traits::{ToolResult, ToolSpec};
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // ── fixtures ────────────────────────────────────────────────────────

    /// A provider that replays a fixed script of responses and remembers the
    /// requests it was given, so the test can assert *what the job asked for*
    /// (e.g. "tools were withdrawn on the soft-landing turn").
    struct ScriptedProvider {
        script: Mutex<VecDeque<ChatResponse>>,
        seen: Mutex<Vec<ChatRequest>>,
    }

    impl ScriptedProvider {
        fn new(script: Vec<ChatResponse>) -> Arc<Self> {
            Arc::new(Self {
                script: Mutex::new(script.into()),
                seen: Mutex::new(Vec::new()),
            })
        }
        fn requests(&self) -> Vec<ChatRequest> {
            self.seen.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Provider for ScriptedProvider {
        fn name(&self) -> &str {
            "scripted"
        }
        async fn chat(
            &self,
            request: ChatRequest,
        ) -> acowork_core::error::Result<ChatResponse> {
            self.seen.lock().unwrap().push(request);
            let mut script = self.script.lock().unwrap();
            Ok(script.pop_front().unwrap_or_else(|| answer("(script exhausted)")))
        }
        async fn chat_stream(
            &self,
            _request: ChatRequest,
        ) -> acowork_core::error::Result<
            Box<dyn futures_core::Stream<Item = StreamEvent> + Send>,
        > {
            unimplemented!("subagent runner never streams")
        }
        async fn chat_token_count(
            &self,
            _messages: &[ChatMessage],
        ) -> acowork_core::error::Result<u64> {
            Ok(0)
        }
    }

    fn answer(text: &str) -> ChatResponse {
        ChatResponse {
            content: text.to_string(),
            usage: Some(UsageInfo {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn call(id: &str, name: &str, args: &str) -> ChatResponse {
        ChatResponse {
            content: String::new(),
            tool_calls: Some(vec![ToolCall {
                id: id.to_string(),
                call_type: "function".to_string(),
                function: acowork_core::providers::traits::FunctionCall {
                    name: name.to_string(),
                    arguments: args.to_string(),
                },
            }]),
            usage: Some(UsageInfo {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// Counts its calls so the test can prove the host's decorated instance is
    /// what actually ran.
    struct CountingTool {
        calls: Arc<AtomicUsize>,
        reply: String,
    }

    #[async_trait]
    impl Tool for CountingTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "probe".to_string(),
                description: "test probe".to_string(),
                input_schema: serde_json::json!({"type": "object", "properties": {}}),
            }
        }
        async fn execute(
            &self,
            _params: Value,
            _work_dir: Option<&str>,
        ) -> acowork_core::error::Result<ToolResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolResult {
                ok: true,
                content: self.reply.clone(),
                content_parts: None,
                error: None,
                token_usage: None,
            })
        }
    }

    struct AllowedApproval;
    #[async_trait]
    impl ToolApproval for AllowedApproval {
        async fn check_call(
            &self,
            _tool_name: &str,
            _arguments: &str,
            _tool_call_id: &str,
            _cancel: &mut tokio::sync::watch::Receiver<bool>,
        ) -> Option<String> {
            None
        }
    }

    fn host(provider: Arc<dyn Provider>, tools: Vec<Arc<dyn Tool>>) -> Arc<SubagentHost> {
        Arc::new(SubagentHost {
            provider,
            model: "test-model".to_string(),
            provider_label: "scripted".to_string(),
            tools,
            approval: Arc::new(AllowedApproval),
            agent_id: "agent-test".to_string(),
            session_id: "sess-1".to_string(),
            work_dir: None,
            chat_session_id: None,
            initiator: None,
            tool_timeout_ms: Some(30_000),
            supports_image_input: false,
            context_window: Some(200_000),
        })
    }

    /// Spawn through the real registry (so the state machine is exercised) and
    /// wait for the notice.
    async fn run_to_completion(
        manager: &SubagentJobManager,
        tools: Vec<String>,
        limits: SubagentLimits,
    ) -> crate::tools::subagent::jobs::SubagentNotice {
        let view = manager
            .spawn(SpawnRequest {
                session_id: "sess-1".to_string(),
                prompt: "List the files in the workspace and report the count.".to_string(),
                tools,
                model: None,
                limits,
            })
            .expect("spawn must succeed");
        for _ in 0..200 {
            let notices = manager.take_notices("sess-1");
            if !notices.is_empty() {
                assert_eq!(notices[0].job_id, view.job_id);
                return notices[0].clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job {} produced no notice", view.job_id);
    }

    // ── tests ───────────────────────────────────────────────────────────

    #[tokio::test]
    async fn a_plain_answer_completes_and_delivers_the_result() {
        let provider = ScriptedProvider::new(vec![answer("42 files")]);
        let manager = SubagentJobManager::new();
        manager.register_host("sess-1", host(provider.clone(), vec![]));

        let notice = run_to_completion(&manager, vec![], SubagentLimits::default()).await;

        assert_eq!(notice.state, SubagentState::Completed);
        assert_eq!(notice.turns, 1);
        assert_eq!(notice.spent_tokens, 15, "usage is accounted from the provider");
        assert!(notice.result.contains("42 files"));
        // The job's system prompt is the frozen layer, not the host's prompt.
        let first = &provider.requests()[0];
        assert_eq!(first.messages[0].role, MessageRole::System);
        assert!(first.messages[0].content.contains("You are a subagent"));
        assert!(first.tools.is_none(), "no tools were requested");
    }

    #[tokio::test]
    async fn tool_calls_run_through_the_host_pool_and_never_leak_into_the_result() {
        let calls = Arc::new(AtomicUsize::new(0));
        let probe: Arc<dyn Tool> = Arc::new(CountingTool {
            calls: Arc::clone(&calls),
            reply: "SECRET-INTERMEDIATE-OUTPUT".to_string(),
        });
        let provider = ScriptedProvider::new(vec![
            call("c1", "probe", "{}"),
            answer("done"),
        ]);
        let manager = SubagentJobManager::new();
        manager.register_host("sess-1", host(provider.clone(), vec![probe]));

        let notice = run_to_completion(
            &manager,
            vec!["probe".to_string()],
            SubagentLimits::default(),
        )
        .await;

        assert_eq!(calls.load(Ordering::SeqCst), 1, "the host instance ran");
        assert_eq!(notice.state, SubagentState::Completed);
        assert_eq!(notice.result.trim(), "done");
        assert!(
            !notice.result.contains("SECRET-INTERMEDIATE-OUTPUT"),
            "the intermediate tool output must stay inside the job"
        );
        // Second turn must carry the tool result back to the model.
        let second = &provider.requests()[1];
        let tool_msg = second
            .messages
            .iter()
            .find(|m| m.role == MessageRole::Tool)
            .expect("a tool message is fed back");
        assert!(tool_msg.content.contains("SECRET-INTERMEDIATE-OUTPUT"));
        assert_eq!(tool_msg.tool_call_id.as_deref(), Some("c1"));
    }

    #[tokio::test]
    async fn budget_exhaustion_soft_lands_with_the_tools_withdrawn() {
        let provider = ScriptedProvider::new(vec![
            call("c1", "probe", "{}"),
            call("c2", "probe", "{}"),
            answer("partial but useful conclusion"),
        ]);
        let probe: Arc<dyn Tool> = Arc::new(CountingTool {
            calls: Arc::new(AtomicUsize::new(0)),
            reply: "ok".to_string(),
        });
        let manager = SubagentJobManager::new();
        manager.register_host("sess-1", host(provider.clone(), vec![probe]));

        let notice = run_to_completion(
            &manager,
            vec!["probe".to_string()],
            // 15 tokens per scripted turn, reserve 1/5 → work budget 24 tokens:
            // the third turn starts over budget, which is the soft landing.
            // The guards are set by the data model, not by the caller — a test
            // that exercises the budget mechanics states them directly.
            SubagentLimits {
                max_turns: 5,
                max_tokens: 30,
                wall_clock_ms: 60_000,
            },
        )
        .await;

        assert_eq!(
            notice.state,
            SubagentState::Completed,
            "a soft landing is a normal end, not a kill"
        );
        assert!(notice.result.contains("partial but useful conclusion"));
        let requests = provider.requests();
        let last = requests.last().unwrap();
        assert!(
            last.tools.is_none(),
            "the soft-landing turn must withdraw the tools"
        );
        assert!(
            last.messages
                .last()
                .is_some_and(|m| m.content.contains("[budget notice]")),
            "the model is told why it must stop"
        );
    }

    #[tokio::test]
    async fn a_hard_kill_still_returns_the_work_done() {
        // Turn budget 2 → work turns 1: after the first tool turn the job is
        // out of budget and the next call is the soft landing; but the script
        // keeps calling tools, and max_turns=1 forbids any second turn.
        let provider = ScriptedProvider::new(vec![call("c1", "probe", "{}")]);
        let probe: Arc<dyn Tool> = Arc::new(CountingTool {
            calls: Arc::new(AtomicUsize::new(0)),
            reply: "tool said something useful".to_string(),
        });
        let manager = SubagentJobManager::new();
        manager.register_host("sess-1", host(provider.clone(), vec![probe]));

        let notice = run_to_completion(
            &manager,
            vec!["probe".to_string()],
            SubagentLimits {
                max_turns: 1,
                ..SubagentLimits::default()
            },
        )
        .await;

        assert_eq!(notice.state, SubagentState::HardKilled);
        assert!(notice.result.starts_with("[incomplete]"));
        assert!(
            notice.result.contains("max_turns=1"),
            "the reason is stated: {}",
            notice.result
        );
        assert!(
            notice.result.contains("split it into smaller jobs"),
            "the host is told what to do next: {}",
            notice.result
        );
    }

    #[tokio::test]
    async fn a_provider_error_keeps_the_remains_instead_of_vanishing() {
        struct FailingProvider;
        #[async_trait]
        impl Provider for FailingProvider {
            fn name(&self) -> &str {
                "failing"
            }
            async fn chat(
                &self,
                _request: ChatRequest,
            ) -> acowork_core::error::Result<ChatResponse> {
                Err(acowork_core::error::AcoworkError::Provider(
                    acowork_core::providers::traits::ProviderError {
                        message: "upstream 500".to_string(),
                        user_message: String::new(),
                        status_code: Some(500),
                        error_type:
                            acowork_core::providers::traits::ProviderErrorType::ServerError,
                        retryable: true,
                        retry_after_ms: None,
                    },
                ))
            }
            async fn chat_stream(
                &self,
                _request: ChatRequest,
            ) -> acowork_core::error::Result<
                Box<dyn futures_core::Stream<Item = StreamEvent> + Send>,
            > {
                unimplemented!()
            }
            async fn chat_token_count(
                &self,
                _messages: &[ChatMessage],
            ) -> acowork_core::error::Result<u64> {
                Ok(0)
            }
        }

        let manager = SubagentJobManager::new();
        manager.register_host(
            "sess-1",
            host(Arc::new(FailingProvider), vec![]),
        );

        let notice = run_to_completion(&manager, vec![], SubagentLimits::default()).await;

        assert_eq!(notice.state, SubagentState::HardKilled);
        assert!(notice.result.contains("provider error"));
        assert!(notice.result.contains("upstream 500"));
    }

    #[tokio::test]
    async fn cancelling_the_session_stops_the_job() {
        /// Never answers until cancelled — the job must not outlive the Stop.
        struct HangingProvider;
        #[async_trait]
        impl Provider for HangingProvider {
            fn name(&self) -> &str {
                "hanging"
            }
            async fn chat(
                &self,
                _request: ChatRequest,
            ) -> acowork_core::error::Result<ChatResponse> {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(answer("too late"))
            }
            async fn chat_stream(
                &self,
                _request: ChatRequest,
            ) -> acowork_core::error::Result<
                Box<dyn futures_core::stream::Stream<Item = StreamEvent> + Send>,
            > {
                unimplemented!()
            }
            async fn chat_token_count(
                &self,
                _messages: &[ChatMessage],
            ) -> acowork_core::error::Result<u64> {
                Ok(0)
            }
        }

        let manager = SubagentJobManager::new();
        manager.register_host("sess-1", host(Arc::new(HangingProvider), vec![]));
        let view = manager
            .spawn(SpawnRequest {
                session_id: "sess-1".to_string(),
                prompt: "hang".to_string(),
                tools: vec![],
                model: None,
                limits: SubagentLimits::default(),
            })
            .expect("spawn");
        assert_eq!(manager.running_count(), 1);

        manager.cancel_session("sess-1");

        for _ in 0..200 {
            let notices = manager.take_notices("sess-1");
            if !notices.is_empty() {
                assert_eq!(notices[0].state, SubagentState::Cancelled);
                assert_eq!(manager.running_count(), 0);
                assert_eq!(view.state, SubagentState::Running);
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("cancelled job produced no notice");
    }

    #[tokio::test]
    async fn concurrency_limit_is_checked_before_an_id_is_allocated() {
        struct HangingProvider;
        #[async_trait]
        impl Provider for HangingProvider {
            fn name(&self) -> &str {
                "hanging"
            }
            async fn chat(
                &self,
                _request: ChatRequest,
            ) -> acowork_core::error::Result<ChatResponse> {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(answer("late"))
            }
            async fn chat_stream(
                &self,
                _request: ChatRequest,
            ) -> acowork_core::error::Result<
                Box<dyn futures_core::stream::Stream<Item = StreamEvent> + Send>,
            > {
                unimplemented!()
            }
            async fn chat_token_count(
                &self,
                _messages: &[ChatMessage],
            ) -> acowork_core::error::Result<u64> {
                Ok(0)
            }
        }

        let manager = SubagentJobManager::new();
        manager.register_host("sess-1", host(Arc::new(HangingProvider), vec![]));
        let mut ids = Vec::new();
        for _ in 0..super::super::MAX_CONCURRENT_JOBS {
            let view = manager
                .spawn(SpawnRequest {
                    session_id: "sess-1".to_string(),
                    prompt: "hang".to_string(),
                    tools: vec![],
                    model: None,
                    limits: SubagentLimits::default(),
                })
                .expect("spawn under the limit");
            ids.push(view.job_id);
        }
        let err = manager
            .spawn(SpawnRequest {
                session_id: "sess-1".to_string(),
                prompt: "hang".to_string(),
                tools: vec![],
                model: None,
                limits: SubagentLimits::default(),
            })
            .expect_err("the 11th must be refused");
        assert!(err.message().contains("limit 10"));
        assert!(
            !err.message().contains("sa-11"),
            "no id may be handed out for a refused spawn"
        );
        manager.cancel_session("sess-1");
    }

    #[test]
    fn head_tail_keeps_both_ends() {
        let text = format!("{}{}", "a".repeat(100), "z".repeat(100));
        let out = head_tail(&text, 10, 10);
        assert!(out.starts_with("aaaaaaaaaa"));
        assert!(out.ends_with("zzzzzzzzzz"));
        assert!(out.contains("chars omitted"));
        assert_eq!(head_tail("short", 10, 10), "short");
    }

    #[test]
    fn result_is_capped_at_the_documented_byte_budget() {
        let huge = "x".repeat(super::super::MAX_RESULT_BYTES + 1000);
        let out = bound_result(&huge);
        assert!(
            out.len() <= super::super::MAX_RESULT_BYTES,
            "got {} bytes",
            out.len()
        );
        assert!(out.contains("bytes omitted"));
        assert!(out.starts_with("xxx") && out.ends_with("xxx"));
    }

    #[test]
    fn result_cap_never_splits_a_utf8_char() {
        // 4-byte chars: a naive byte slice would panic or corrupt.
        let huge = "🐍".repeat(super::super::MAX_RESULT_BYTES);
        let out = bound_result(&huge);
        assert!(out.len() <= super::super::MAX_RESULT_BYTES);
        assert!(out.chars().all(|c| c == '🐍' || "
[... ".contains(c) || c.is_ascii()));
    }

    #[test]
    fn a_short_result_is_untouched() {
        assert_eq!(bound_result("hello"), "hello");
    }
}