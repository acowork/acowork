//! The three tools the host LLM sees (design §3).
//!
//! All three are thin **entry points** over [`super::jobs::SubagentJobManager`]:
//! `subagent_spawn` creates a job and returns its id, the other two read the
//! registry. No new wire protocol, no streaming, no polling loop — the result
//! arrives as a completion notice in the host conversation, exactly like
//! ADR-126's shell jobs.
//!
//! They are session-aware tools: a job belongs to the session that spawned it,
//! so `execute()` without a [`ToolContext`] refuses rather than guessing.

use std::sync::Arc;

use acowork_core::tools::traits::{Tool, ToolContext, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;

use super::jobs::{SpawnRequest, SubagentJobManager, SubagentLimits, SubagentState, now_ms};
use super::{ACTION_CANCEL, ACTION_RESULT, ACTION_STATUS, MAX_CONCURRENT_JOBS, MAX_PROMPT_CHARS, TOOL_CONTROL, TOOL_SPAWN};

/// Shared plumbing: every tool in this module needs the registry and the
/// calling session, and none of them may work without both.
fn session_of(ctx: &ToolContext) -> Result<String, ToolResult> {
    ctx.session_id.clone().ok_or_else(|| {
        failed(
            "This tool must be called inside an agent session — no session id was supplied.",
        )
    })
}

fn failed(message: &str) -> ToolResult {
    ToolResult {
        ok: false,
        content: String::new(),
        content_parts: None,
        error: Some(message.to_string()),
        token_usage: None,
    }
}

fn ok_text(content: String) -> ToolResult {
    ToolResult {
        ok: true,
        content,
        content_parts: None,
        error: None,
        token_usage: None,
    }
}

/// `subagent_spawn` — start a background job, return its id.
pub struct SubagentSpawnTool {
    manager: Arc<SubagentJobManager>,
}

impl SubagentSpawnTool {
    pub fn new(manager: Arc<SubagentJobManager>) -> Self {
        Self { manager }
    }

    pub fn spec_value() -> ToolSpec {
        ToolSpec {
            name: TOOL_SPAWN.to_string(),
            description: format!(
                "Start a background subagent that works on ONE self-contained task in its own \
                 context, then notifies you when it finishes. Use it to keep long, tool-heavy \
                 work (reading many files, searching, multi-step investigation) out of this \
                 conversation: the subagent's turns and tool output never enter your context, \
                 you only get the final result.\n\
                 The call returns a job_id IMMEDIATELY. Do not wait and do not poll: a \
                 completion notice appears in this conversation when the job ends (arriving \
                 even if you are idle). Continue with other work in the meantime.\n\
                 The subagent cannot see this conversation and cannot ask you anything, so the \
                 prompt must be complete on its own: what to do, the constraints, and the exact \
                 output format you want back. Max {MAX_PROMPT_CHARS} characters.\n\
                 At most {MAX_CONCURRENT_JOBS} jobs run at once; a spawn over the limit is \
                 refused, not queued."
            ),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": format!(
                            "The complete task brief: requirement, constraints, and the exact \
                             output format. Self-contained — the subagent has no access to this \
                             conversation. Max {MAX_PROMPT_CHARS} characters."
                        )
                    },
                    "tools": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Names of the tools the subagent may use. Must be a subset of \
                                        the tools enabled in this session. Forbidden (refused): \
                                        subagent_spawn, ask_user_question, intent_send, \
                                        chat_history_read, self_evolve. Pass [] when the task needs \
                                        no tools."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional model override. Defaults to the model this session \
                                        is using."
                    }
                },
                "required": ["prompt", "tools"]
            }),
        }
    }
}

#[async_trait]
impl Tool for SubagentSpawnTool {
    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(
        &self,
        _params: Value,
        _work_dir: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        Ok(failed(
            "subagent_spawn must be called inside an agent session (no ToolContext).",
        ))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> acowork_core::error::Result<ToolResult> {
        let session_id = match session_of(ctx) {
            Ok(s) => s,
            Err(e) => return Ok(e),
        };
        let prompt = params
            .get("prompt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tools: Vec<String> = params
            .get("tools")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if params.get("tools").is_none() {
            return Ok(failed(
                "Error: `tools` is required. Pass the exact tool names the job may use, or [] for \
                 none. Refusing silently would make the subagent look capable and then fail.",
            ));
        }
        // No `limits` argument: the guards live in `jobs` and are runaway
        // thresholds, not a budget the caller plans with. A model-declared
        // budget is a guess about a task it has not run yet, and a small guess
        // throws away work that was already paid for.
        let limits = SubagentLimits::default();

        match self.manager.spawn(SpawnRequest {
            session_id,
            prompt,
            tools,
            model: params
                .get("model")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            limits,
        }) {
            Ok(view) => Ok(ok_text(format!(
                "job_id={} state={} model={} tools=[{}] guards=[{}]\n\
                 Started. Do not poll — a completion notice will appear in this conversation \
                 when the job ends. If you need the text again later, call {TOOL_CONTROL} with \
                 action=result and this job_id; action=status shows how far the job is and what \
                 it is doing, action=cancel stops it.",
                view.job_id,
                view.state.as_str(),
                view.model,
                view.tool_names.join(", "),
                view.limits.describe()
            ))),
            Err(err) => Ok(failed(err.message())),
        }
    }
}

/// `subagent_control` — the one control tool: `status` (registry read),
/// `result` (read one job's text back) and `cancel` (stop one).
///
/// Three specs for three one-word intents would cost the model a choice every
/// turn and cost the prompt three descriptions, while the schemas are the same
/// shape (`job_id`). `spawn` stays a separate tool: its schema (prompt / tools /
/// model) has nothing in common with addressing a job that already exists.
pub struct SubagentControlTool {
    manager: Arc<SubagentJobManager>,
}

impl SubagentControlTool {
    pub fn new(manager: Arc<SubagentJobManager>) -> Self {
        Self { manager }
    }

    pub fn spec_value() -> ToolSpec {
        ToolSpec {
            name: TOOL_CONTROL.to_string(),
            description: "Inspect or stop this session's subagent jobs. `status` lists them — \
                          state, elapsed, turns, tokens spent, how full the job's own context \
                          window is, and what its last turn called; `result` reads one job's \
                          text back (the completion notice already carries it once the job \
                          ends); `cancel` stops one and yields a salvaged partial result. Do not \
                          poll a running job: the notice arrives on its own."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [ACTION_STATUS, ACTION_RESULT, ACTION_CANCEL],
                        "description": "status (list, default) | result (read one job) | cancel (stop one job)."
                    },
                    "job_id": {
                        "type": "string",
                        "description": "The job id from subagent_spawn. Required for result and cancel; omit to list every job of this session."
                    }
                },
                "required": ["action"]
            }),
        }
    }

    /// `status` — the two questions a host asks while a job runs: how far along
    /// is it (`turns` / `tokens` / `ctx`) and what is it doing (`last:`).
    fn render_status(&self, session_id: &str, job_id: Option<&str>) -> String {
        let views = self.manager.status(session_id, job_id);
        if views.is_empty() {
            return match job_id {
                Some(id) => format!("No job {id} in this session."),
                None => "No subagent jobs in this session.".to_string(),
            };
        }
        let mut out = String::new();
        for v in views {
            // No `x/limit` denominators: the guards are runaway thresholds the
            // host cannot act on, and printing them invites "retry with a bigger
            // number" that the tool does not accept.
            out.push_str(&format!(
                "job_id={} state={} elapsed={}s turns={} tokens={} ctx={} model={}\n  task: {}\n",
                v.job_id,
                v.state.as_str(),
                now_ms().saturating_sub(v.started_at_ms).max(v.elapsed_ms) / 1000,
                v.turns,
                v.spent_tokens,
                ctx_usage(v.context_tokens, v.context_window),
                v.model,
                v.label
            ));
            if let Some(p) = &v.progress {
                // The last turn is the only honest "now": it is what the job
                // did, not what it said it would do.
                out.push_str(&format!("  last: turn {}", p.turn));
                if !p.tools.is_empty() {
                    out.push_str(&format!(" · tools {}", p.tools.join(", ")));
                }
                if !p.text.is_empty() {
                    out.push_str(&format!(" · \"{}\"", p.text));
                }
                out.push('\n');
            }
        }
        out
    }

    /// `result` — the text, or the reason there is none yet.
    fn read_result(&self, session_id: &str, job_id: Option<&str>) -> ToolResult {
        let Some(job_id) = job_id else {
            return failed("Error: `job_id` is required for action=result.");
        };
        let Some(view) = self.manager.result(session_id, job_id) else {
            return failed(&format!("Error: no job {job_id} in this session."));
        };
        match view.state {
            SubagentState::Running => ok_text(format!(
                "job_id={} state=running elapsed={}s turns={} tokens={} ctx={}\nNo result yet — \
                 the completion notice will deliver it. Do not poll.",
                view.job_id,
                view.elapsed_ms / 1000,
                view.turns,
                view.spent_tokens,
                ctx_usage(view.context_tokens, view.context_window)
            )),
            _ => ok_text(format!(
                "job_id={} state={} turns={} tokens={}\n--- result ---\n{}",
                view.job_id,
                view.state.as_str(),
                view.turns,
                view.spent_tokens,
                view.result.unwrap_or_default()
            )),
        }
    }

    /// `cancel` — a signal, not a kill. The runner yields at its next await
    /// point, so the answer says "requested": reporting "stopped" would have the
    /// host believe a job ends while it is still spending.
    fn cancel(&self, session_id: &str, job_id: Option<&str>) -> ToolResult {
        let Some(job_id) = job_id else {
            return failed("Error: `job_id` is required for action=cancel.");
        };
        let Some(view) = self.manager.cancel_for_session(session_id, job_id) else {
            return failed(&format!("Error: no job {job_id} in this session."));
        };
        if view.state.is_terminal() {
            return ok_text(format!(
                "job_id={} was already {} — nothing to stop.",
                view.job_id,
                view.state.as_str()
            ));
        }
        ok_text(format!(
            "job_id={} cancel requested (state={}). It stops at its next yield point and the \
             completion notice will carry the salvaged partial result.",
            view.job_id,
            view.state.as_str()
        ))
    }
}

/// `13.4k/200k (7%)` — occupancy against the job's own context budget. The
/// occupancy alone when the denominator is unknown (job model ≠ host model):
/// a percentage over the wrong window is worse than none.
fn ctx_usage(tokens: u64, window: Option<u64>) -> String {
    match window.filter(|w| *w > 0) {
        Some(w) => {
            // Clamped both places: an over-full turn (provider counted more
            // than the window) must not print "240k/200k (120%)".
            let tokens = tokens.min(w);
            format!("{}/{} ({}%)", human(tokens), human(w), tokens * 100 / w)
        }
        None => human(tokens),
    }
}

/// `950`, `13.4k`, `200k` — a token counter is read, not computed with.
fn human(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let k = n as f64 / 1000.0;
    if k >= 100.0 {
        format!("{k:.0}k")
    } else {
        format!("{k:.1}k")
    }
}

#[async_trait]
impl Tool for SubagentControlTool {
    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(
        &self,
        _params: Value,
        _work_dir: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        Ok(failed(
            "subagent_control must be called inside an agent session (no ToolContext).",
        ))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> acowork_core::error::Result<ToolResult> {
        let session_id = match session_of(ctx) {
            Ok(s) => s,
            Err(e) => return Ok(e),
        };
        let job_id = params
            .get("job_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());
        Ok(match params.get("action").and_then(|v| v.as_str()) {
            Some(ACTION_RESULT) => self.read_result(&session_id, job_id),
            Some(ACTION_CANCEL) => self.cancel(&session_id, job_id),
            None | Some(ACTION_STATUS) => ok_text(self.render_status(&session_id, job_id)),
            Some(other) => failed(&format!(
                "Error: unknown action `{other}`. Use one of: {ACTION_STATUS}, {ACTION_RESULT}, \
                 {ACTION_CANCEL}."
            )),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::tool_approval::{RefuseGated, ToolApproval};
    use crate::tools::subagent::SubagentHost;
    use acowork_core::providers::traits::{
        ChatMessage, ChatRequest, ChatResponse, Provider, StreamEvent,
    };
    use acowork_core::tools::traits::ToolSpec as CoreSpec;

    struct NeverCalledProvider;
    #[async_trait]
    impl Provider for NeverCalledProvider {
        fn name(&self) -> &str {
            "never"
        }
        async fn chat(
            &self,
            _request: ChatRequest,
        ) -> acowork_core::error::Result<ChatResponse> {
            Ok(ChatResponse {
                content: "done".to_string(),
                ..Default::default()
            })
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

    struct ProbeTool;
    #[async_trait]
    impl Tool for ProbeTool {
        fn spec(&self) -> CoreSpec {
            CoreSpec {
                name: "probe".to_string(),
                description: "probe".to_string(),
                input_schema: serde_json::json!({"type": "object", "properties": {}}),
            }
        }
        async fn execute(
            &self,
            _params: Value,
            _work_dir: Option<&str>,
        ) -> acowork_core::error::Result<ToolResult> {
            Ok(ok_text("probe".to_string()))
        }
    }

    fn manager_with_host() -> Arc<SubagentJobManager> {
        let manager = Arc::new(SubagentJobManager::new());
        let approval: Arc<dyn ToolApproval> = Arc::new(RefuseGated::new(
            acowork_core::ShellApprovalThreshold::Low,
            Arc::new(crate::security::shell_risk::ShellRiskRules::default()),
        ));
        manager.register_host(
            "sess-1",
            Arc::new(SubagentHost {
                provider: Arc::new(NeverCalledProvider),
                model: "m".to_string(),
                provider_label: "never".to_string(),
                tools: vec![Arc::new(ProbeTool)],
                approval,
                agent_id: "a".to_string(),
                session_id: "sess-1".to_string(),
                work_dir: None,
                chat_session_id: None,
                initiator: None,
                tool_timeout_ms: None,
                supports_image_input: false,
                context_window: Some(200_000),
            }),
        );
        manager
    }

    fn ctx() -> ToolContext {
        ToolContext {
            session_id: Some("sess-1".to_string()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn spawn_returns_an_id_without_waiting() {
        let manager = manager_with_host();
        let tool = SubagentSpawnTool::new(Arc::clone(&manager));
        let result = tool
            .execute_with_context(
                serde_json::json!({"prompt": "do a thing", "tools": ["probe"]}),
                &ctx(),
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        assert!(result.content.contains("job_id=sa-1"));
        assert!(result.content.contains("Do not poll"));
        manager.cancel_session("sess-1");
    }

    #[tokio::test]
    async fn missing_tools_argument_is_refused_rather_than_defaulted() {
        let manager = manager_with_host();
        let tool = SubagentSpawnTool::new(Arc::clone(&manager));
        let result = tool
            .execute_with_context(serde_json::json!({"prompt": "x"}), &ctx())
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(result.error.unwrap().contains("`tools` is required"));
    }

    #[tokio::test]
    async fn a_forbidden_tool_is_refused_and_nothing_is_spawned() {
        let manager = manager_with_host();
        let tool = SubagentSpawnTool::new(Arc::clone(&manager));
        let result = tool
            .execute_with_context(
                serde_json::json!({"prompt": "x", "tools": ["ask_user_question"]}),
                &ctx(),
            )
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(result.error.as_deref().unwrap().contains("forbidden"));
        assert_eq!(manager.running_count(), 0);
    }

    #[tokio::test]
    async fn tools_without_a_session_are_refused_not_guessed() {
        let manager = manager_with_host();
        for result in [
            SubagentSpawnTool::new(Arc::clone(&manager))
                .execute_with_context(serde_json::json!({"prompt": "x", "tools": []}), &ToolContext::default())
                .await
                .unwrap(),
            SubagentControlTool::new(Arc::clone(&manager))
                .execute_with_context(
                    serde_json::json!({"action": "status"}),
                    &ToolContext::default(),
                )
                .await
                .unwrap(),
            SubagentControlTool::new(Arc::clone(&manager))
                .execute_with_context(
                    serde_json::json!({"action": "result", "job_id": "sa-1"}),
                    &ToolContext::default(),
                )
                .await
                .unwrap(),
            SubagentControlTool::new(Arc::clone(&manager))
                .execute_with_context(
                    serde_json::json!({"action": "cancel", "job_id": "sa-1"}),
                    &ToolContext::default(),
                )
                .await
                .unwrap(),
        ] {
            assert!(!result.ok);
        }
    }

    #[tokio::test]
    async fn status_and_result_read_the_registry_of_this_session_only() {
        let manager = manager_with_host();
        let spawn = SubagentSpawnTool::new(Arc::clone(&manager));
        let spawned = spawn
            .execute_with_context(
                serde_json::json!({"prompt": "count files", "tools": []}),
                &ctx(),
            )
            .await
            .unwrap();
        let job_id = spawned.content.split_whitespace().next().unwrap().to_string();
        assert!(job_id.starts_with("job_id=sa-"));

        let status = SubagentControlTool::new(Arc::clone(&manager))
            .execute_with_context(serde_json::json!({"action": "status"}), &ctx())
            .await
            .unwrap();
        assert!(status.content.contains("count files"));

        // A different session cannot read the job.
        let other = ToolContext {
            session_id: Some("sess-2".to_string()),
            ..Default::default()
        };
        let foreign = SubagentControlTool::new(Arc::clone(&manager))
            .execute_with_context(
                serde_json::json!({
                    "action": "result",
                    "job_id": job_id.trim_start_matches("job_id=")
                }),
                &other,
            )
            .await
            .unwrap();
        assert!(!foreign.ok);
        assert_eq!(
            manager
                .status("sess-2", None)
                .len(),
            0,
            "job lists are session-scoped"
        );
    }

    /// The Desktop Pending strip reads this projection, so it must name the
    /// job the instant the tool result does — and must stop naming it once the
    /// job is terminal, or a finished job keeps a "still running" chip.
    #[tokio::test]
    async fn the_pending_projection_tracks_the_job_lifecycle() {
        let manager = manager_with_host();
        let spawn = SubagentSpawnTool::new(Arc::clone(&manager));
        let spawned = spawn
            .execute_with_context(
                serde_json::json!({
                    "prompt": "count the files
and report the total",
                    "tools": ["probe"],
                }),
                &ctx(),
            )
            .await
            .unwrap();
        assert!(spawned.ok, "{:?}", spawned.error);

        // No await since the spawn: the runner task has not been polled, so
        // the job is exactly what the reader should see right now.
        let running = manager.list_running_proto("sess-1");
        assert_eq!(running.len(), 1, "a started job must be visible");
        let job = &running[0];
        assert!(job.job_id.starts_with("sa-"));
        assert_eq!(job.task, "count the files", "the chip shows the first line");
        assert!(job.prompt.contains("report the total"), "the full brief is readable");
        assert_eq!(job.model, "m");
        assert_eq!(job.tools, vec!["probe".to_string()]);
        assert!(job.started_at_ms > 0);
        assert!(
            manager.list_running_proto("sess-2").is_empty(),
            "jobs are session-scoped"
        );

        // The provider answers on the first turn → the job completes, and the
        // strip must drop it (the notice carries the outcome from here).
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            manager.list_running_proto("sess-1").is_empty(),
            "a terminal job must leave the pending projection"
        );
        assert!(manager.has_pending_notices("sess-1"));
    }

    #[test]
    fn specs_name_the_documented_contract() {
        let spawn = SubagentSpawnTool::spec_value();
        assert_eq!(spawn.name, TOOL_SPAWN);
        assert!(spawn.description.contains("Do not wait and do not poll"));
        let required = spawn.input_schema["required"].as_array().unwrap();
        assert!(required.iter().any(|v| v == "prompt"));
        assert!(required.iter().any(|v| v == "tools"));
        let control = SubagentControlTool::spec_value();
        assert_eq!(control.name, TOOL_CONTROL);
        let actions = control.input_schema["properties"]["action"]["enum"]
            .as_array()
            .unwrap();
        assert_eq!(
            actions,
            &vec![
                serde_json::json!(ACTION_STATUS),
                serde_json::json!(ACTION_RESULT),
                serde_json::json!(ACTION_CANCEL),
            ],
            "the three actions are the whole control surface"
        );
        assert_eq!(
            control.input_schema["required"],
            serde_json::json!(["action"]),
            "action is the one required field"
        );
    }

    #[test]
    fn usage_reads_as_occupancy_not_spend() {
        assert_eq!(human(950), "950");
        assert_eq!(human(13_400), "13.4k");
        assert_eq!(human(200_000), "200k");
        assert_eq!(ctx_usage(13_400, Some(200_000)), "13.4k/200k (6%)");
        assert_eq!(
            ctx_usage(13_400, None),
            "13.4k",
            "no denominator, no percentage"
        );
        assert_eq!(
            ctx_usage(u64::MAX, Some(200_000)),
            "200k/200k (100%)",
            "an over-full turn is clamped, never above 100%"
        );
    }

    #[tokio::test]
    async fn an_unknown_action_is_refused_with_the_valid_ones() {
        let manager = manager_with_host();
        let out = SubagentControlTool::new(Arc::clone(&manager))
            .execute_with_context(serde_json::json!({"action": "kill"}), &ctx())
            .await
            .unwrap();
        assert!(!out.ok);
        let err = out.error.unwrap_or_default();
        assert!(err.contains(ACTION_STATUS) && err.contains(ACTION_CANCEL), "{err}");
    }

    #[tokio::test]
    async fn cancel_reports_requested_not_stopped() {
        let manager = manager_with_host();
        let spawned = SubagentSpawnTool::new(Arc::clone(&manager))
            .execute_with_context(
                serde_json::json!({"prompt": "long task", "tools": []}),
                &ctx(),
            )
            .await
            .unwrap();
        let job_id = spawned
            .content
            .split_whitespace()
            .next()
            .unwrap()
            .trim_start_matches("job_id=")
            .to_string();

        // No await since the spawn: the runner task has not been polled, so the
        // job is running and the honest answer is "requested".
        let out = SubagentControlTool::new(Arc::clone(&manager))
            .execute_with_context(
                serde_json::json!({"action": ACTION_CANCEL, "job_id": job_id}),
                &ctx(),
            )
            .await
            .unwrap();
        assert!(out.ok, "{:?}", out.error);
        assert!(out.content.contains("cancel requested"), "{}", out.content);

        // A finished job has nothing left to stop.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let again = SubagentControlTool::new(Arc::clone(&manager))
            .execute_with_context(
                serde_json::json!({"action": ACTION_CANCEL, "job_id": job_id}),
                &ctx(),
            )
            .await
            .unwrap();
        assert!(again.ok, "{:?}", again.error);
        assert!(again.content.contains("nothing to stop"), "{}", again.content);
    }

    #[tokio::test]
    async fn a_missing_job_id_is_refused_not_defaulted() {
        let manager = manager_with_host();
        for action in [ACTION_RESULT, ACTION_CANCEL] {
            let out = SubagentControlTool::new(Arc::clone(&manager))
                .execute_with_context(serde_json::json!({ "action": action }), &ctx())
                .await
                .unwrap();
            assert!(!out.ok, "{action} without a job id must not guess");
        }
    }
}
