//! Subagent = a background job that runs an LLM-authored task in its own
//! context, out of the host session's window.
//!
//! Technical design: `项目管理/p-66e68d1a/技术方案/子代理异步任务工具-技术方案.md`.
//! Shape, in one line: the host LLM calls `subagent_spawn`, gets a `job_id`
//! back immediately, and receives a completion notice later — the same
//! soft-yield/asynchronous contract shell jobs have under ADR-126. The value
//! is that the subagent's own turns (its tool calls and their outputs) never
//! enter the host window, so a long session stays sharp and cheap.
//!
//! Layering (module rule: data model → middleware → business):
//!
//! | file | layer | owns |
//! |---|---|---|
//! | [`jobs`] | data model | job records, state machine, notice queue, per-session host snapshots |
//! | [`prompt`] | data model | the frozen platform prompt layer + task-prompt validation |
//! | [`runner`] | business | one job's provider→tool loop and its budget |
//! | [`tools`] | business (entry) | the two tools the host LLM sees |
//!
//! Deliberate non-goals (v1): no persistence, no resume, no nested subagents, no
//! mid-flight bidirectional chat, no subagent-side compaction.

pub mod jobs;
pub mod prompt;
pub mod runner;
pub mod tools;

use std::sync::Arc;

use acowork_core::providers::traits::Provider;
use acowork_core::tools::traits::Tool;

use crate::security::tool_approval::ToolApproval;

/// The host-facing tool names. One action (spawn), one control multiplexer —
/// no protocol. `status` / `result` / `cancel` share a schema because they all
/// mean "address a job id (or this session's job list) and read/mutate it",
/// and three near-identical specs only cost the model choices.
pub const TOOL_SPAWN: &str = "subagent_spawn";
pub const TOOL_CONTROL: &str = "subagent_control";

/// The control actions.
pub const ACTION_STATUS: &str = "status";
pub const ACTION_RESULT: &str = "result";
pub const ACTION_CANCEL: &str = "cancel";

/// Concurrent jobs per agent (running + stopping), counted **before** an id is
/// allocated; the 11th spawn is refused rather than queued (design §8).
pub const MAX_CONCURRENT_JOBS: usize = 10;

/// `metadata.type` of the injected completion notice row, so a reader can
/// remap it to a folded system card instead of a human bubble (mirrors
/// `META_TYPE_SHELL_JOB_COMPLETED`).
pub const META_TYPE_SUBAGENT_COMPLETED: &str = "subagent_completed";

/// Hard cap on the host-authored task prompt (`prompt > 2000 → refuse spawn`).
/// The prompt is paid for on **every** subagent turn, so it is the one input
/// whose size is not the host's free choice (design §5).
pub const MAX_PROMPT_CHARS: usize = 2000;

/// Hard cap on the result text handed back to the host window (design §2).
pub const MAX_RESULT_BYTES: usize = 32 * 1024;

/// Tools a subagent may never be given:
/// - `subagent_spawn` — the tree is one level deep;
/// - `subagent_control` — the job's `ToolContext.session_id` is the **host**
///   session, so this tool would let a job cancel its siblings and read their
///   results: control belongs to the one who started the work;
/// - `ask_user_question` — a background job has no human to answer it;
/// - `intent_send` / `chat_history_read` — the host's conversation and its
///   peers are the host's, not the job's;
/// - `self_evolve` — identity changes stay in the foreground where they are
///   approved;
/// - `context_archive` / `context_index` / `context_recall` (ADR-129 §8) — the
///   branch store belongs to the **host** session, and a job's `ToolContext`
///   carries the host's session id, so a job could otherwise archive or page
///   through the conversation it was started from.
pub const FORBIDDEN_TOOL_NAMES: &[&str] = &[
    TOOL_SPAWN,
    TOOL_CONTROL,
    "ask_user_question",
    "intent_send",
    "chat_history_read",
    "self_evolve",
    crate::tools::context_branch::TOOL_ARCHIVE,
    crate::tools::context_branch::TOOL_INDEX,
    crate::tools::context_branch::TOOL_RECALL,
];

/// Everything one job needs from the session it was spawned from.
///
/// A **snapshot**, not a handle to the live agent: the runner must not be able
/// to read a host session's mutable state, and the host must not have to know
/// that a job is running. The agent loop rebuilds and re-registers it at every
/// tool round, so model / provider / tool-pool switches are picked up.
pub struct SubagentHost {
    /// The provider the host session is using right now.
    pub provider: Arc<dyn Provider>,
    /// The model the host session resolved for this turn.
    pub model: String,
    /// Provider label, for the result header and logs.
    pub provider_label: String,
    /// The host's activated tool pool — decorated instances, already through
    /// `ToolRegistry::activate` (path guard + rate limiter), reused as-is.
    pub tools: Vec<Arc<dyn Tool>>,
    /// The human-approval channel gated tools must pass. Never `None`: an
    /// executor without a channel gets [`crate::security::tool_approval::RefuseGated`]
    /// and refuses instead of hanging (design §11).
    pub approval: Arc<dyn ToolApproval>,
    /// Host agent id, stamped into per-call audit rows.
    pub agent_id: String,
    /// Host session id. Kept as the `ToolContext.session_id` of subagent tool
    /// calls so a host Stop cascade also reaches shells the job started.
    pub session_id: String,
    /// Host workspace directory (relative paths resolve against it).
    pub work_dir: Option<String>,
    /// Host chat session, for tools that report into the conversation.
    pub chat_session_id: Option<String>,
    /// Who started the host turn.
    pub initiator: Option<String>,
    /// Per-call tool ceiling (ADR-126 `Timeouts.tool_timeout_ms`).
    pub tool_timeout_ms: Option<u64>,
    /// Whether the host model accepts image input — the same predicate the
    /// host uses for its own `image_read` calls, so a job cannot hand the
    /// provider pixels the model never accepted.
    pub supports_image_input: bool,
    /// The host session's resolved context budget (ADR-074: the single
    /// denominator every context-usage percentage uses). `None` when the job
    /// runs under a different model than the host's, because then this number
    /// is not its window and a percentage over it would be a lie.
    pub context_window: Option<u64>,
}