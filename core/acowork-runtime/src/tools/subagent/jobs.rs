//! Subagent job registry — the **data model** of the feature.
//!
//! Everything that survives a job (its record, its state, its result, the
//! notice waiting to be injected) lives here; the loop that produces those
//! facts lives in [`super::runner`] and knows nothing about sessions, queues or
//! wake callbacks. The three tools read this registry and never touch it
//! directly — they go through the methods below, which is what keeps the
//! state machine in one place.
//!
//! State machine (terminal states never change):
//!
//! ```text
//!            spawn
//!              |
//!              v
//!          [Running] --finish--> [Completed]
//!              |                 [HardKilled]
//!              |--cancel-------->[Cancelled]
//!              |--error--------->[Failed]
//! ```

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use acowork_core::tools::traits::Tool;
use tokio::sync::watch;

use crate::tools::subagent::{FORBIDDEN_TOOL_NAMES, MAX_CONCURRENT_JOBS, runner};

/// Wall-clock grace given to a job that hit its wall-clock limit, so it can
/// still answer (design §6: the clock cannot be reserved, so it gets a fixed
/// window instead of a fraction of the budget).
pub const WALL_CLOCK_GRACE_MS: u64 = 30_000;

/// The guards on one job are **runaway guards, not planning knobs**.
///
/// A limit here exists for one failure: a job that has stopped being a task and
/// become a defect (an infinite tool loop, a provider that keeps re-reading the
/// same context). Every value therefore sits far above the heaviest realistic
/// run, so a working job never meets one — and the host LLM can neither set nor
/// see them. The first release let the model declare `limits{max_turns,
/// max_tokens, wall_clock_ms}`; it guessed small, and jobs died after ~5 turns
/// with the token budget spent, which costs *more* than it saves: the work is
/// billed and thrown away (design §6).
///
/// Each number is derived rather than picked:
///
/// - turns — the same definition of "runaway" the platform already applies to
///   the foreground loop, `RuntimeConfig::max_iterations` (500). A subagent gets
///   no smaller allowance than the agent that spawned it. It is a literal here
///   only because a `const` cannot read a config default; the test below pins
///   the two together so a change to either fails the build.
/// - tokens — [`DEFAULT_MAX_TURNS`] × one nominal context window
///   ([`crate::config::DEFAULT_CONTEXT_WINDOW`]). `spent_tokens` is the sum of
///   every turn's prompt+completion, so this is what 500 turns of full-context
///   work costs; below that a token counter says nothing about whether the job
///   is productive.
/// - wall clock — the time those turns take at ~25 s per turn (model + tools),
///   rounded up. A single provider call is already bounded by
///   `Timeouts.provider_request_timeout_ms`, so this only closes a job whose
///   turns keep coming back.
pub const DEFAULT_MAX_TURNS: u32 = 500;
pub const DEFAULT_MAX_TOKENS: u64 = DEFAULT_MAX_TURNS as u64 * crate::config::DEFAULT_CONTEXT_WINDOW;
pub const DEFAULT_WALL_CLOCK_MS: u64 = 4 * 60 * 60 * 1000;

/// Fraction of `max_tokens` kept back for the soft-landing turn: the job must
/// always be able to pay for one final answer instead of dying mid-sentence
/// (design §6.1).
pub const SOFT_LANDING_RESERVE_DIVISOR: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentState {
    Running,
    Completed,
    /// Ran out of budget and was stopped; the result carries whatever was
    /// salvaged (design §6.2).
    HardKilled,
    Cancelled,
    /// The provider or a wiring error failed the job before it could answer.
    Failed,
}

impl SubagentState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::HardKilled => "hard_killed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

/// What one job is allowed to spend.
///
/// Carried as a value (not read from the constants at each use) so the limits
/// a job actually ran under travel with it — the notice, `subagent_control` and
/// the hard-kill reason all quote the same numbers. There is no way to set it
/// from the tool call: see the constants above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentLimits {
    pub max_turns: u32,
    pub max_tokens: u64,
    pub wall_clock_ms: u64,
}

impl Default for SubagentLimits {
    fn default() -> Self {
        Self {
            max_turns: DEFAULT_MAX_TURNS,
            max_tokens: DEFAULT_MAX_TOKENS,
            wall_clock_ms: DEFAULT_WALL_CLOCK_MS,
        }
    }
}

impl SubagentLimits {
    /// Turn budget available for *work* — one turn is held back for the
    /// soft-landing answer.
    pub fn work_turns(&self) -> u32 {
        self.max_turns.saturating_sub(1).max(1)
    }

    /// Token budget available for *work* — a slice is held back for the
    /// soft-landing answer.
    pub fn work_tokens(&self) -> u64 {
        let reserve = self.max_tokens / SOFT_LANDING_RESERVE_DIVISOR;
        self.max_tokens.saturating_sub(reserve).max(1)
    }

    pub fn describe(&self) -> String {
        format!(
            "max_turns={} max_tokens={} wall_clock_ms={}",
            self.max_turns, self.max_tokens, self.wall_clock_ms
        )
    }
}

/// How a job ended and what it produced.
#[derive(Debug, Clone)]
pub struct SubagentOutcome {
    pub state: SubagentState,
    pub text: String,
    pub spent_tokens: u64,
    pub turns: u32,
}

/// A job that has ended and has not yet been shown to the host LLM.
#[derive(Debug, Clone)]
pub struct SubagentNotice {
    pub job_id: String,
    pub state: SubagentState,
    pub label: String,
    /// The task prompt the job ran with. Kept so the `kind=Job` branch can
    /// record what was asked of it (ADR-129 §8: `jobs/J-*.jsonl` is the job's
    /// own context, and the prompt is the part of it the host still has).
    pub prompt: String,
    pub model: String,
    /// Provider the job ran on — a result is not reproducible without it.
    pub provider: String,
    pub spent_tokens: u64,
    pub turns: u32,
    pub limits: SubagentLimits,
    pub result: String,
}

impl SubagentNotice {
    /// The text of the injected `User` row.
    ///
    /// A result that did not complete is labelled as such in the first line:
    /// the host must not mistake a salvaged partial answer for a finished one.
    pub fn format_text(&self) -> String {
        let header = if self.state == SubagentState::Completed {
            format!(
                "[subagent finished] job_id={} state={} turns={} tokens={}",
                self.job_id,
                self.state.as_str(),
                self.turns,
                self.spent_tokens
            )
        } else {
            format!(
                "[subagent stopped early] job_id={} state={} turns={} tokens={} guards=[{}]",
                self.job_id,
                self.state.as_str(),
                self.turns,
                self.spent_tokens,
                self.limits.describe()
            )
        };
        format!(
            "{header}\ntask: {}\nmodel: {}\n--- result ---\n{}",
            self.label, self.model, self.result
        )
    }
}

/// A job as the `subagent_control` tool sees it.
#[derive(Debug, Clone)]
pub struct SubagentJobView {
    pub job_id: String,
    pub state: SubagentState,
    /// First line of the prompt — the one-line task label.
    pub label: String,
    /// The task prompt itself. Carried so a still-running job can be described
    /// to the reader (the Desktop pending chip opens on it); jobs never see
    /// another job's prompt, and this is not what `subagent_control` prints.
    pub prompt: String,
    pub model: String,
    pub tool_names: Vec<String>,
    pub limits: SubagentLimits,
    pub spent_tokens: u64,
    pub turns: u32,
    /// Input tokens of the job's **last** turn — how full its own window is.
    /// Not the spend: `spent_tokens` is the cumulative bill, this is the
    /// occupancy. `0` until the first turn answers.
    pub context_tokens: u64,
    /// The denominator for `context_tokens`, or `None` when it is unknown
    /// (job model ≠ host model) — then no percentage is printed.
    pub context_window: Option<u64>,
    pub started_at_ms: u64,
    pub elapsed_ms: u64,
    /// What the job was doing on its last turn. `None` until it takes one.
    pub progress: Option<JobProgress>,
    pub result: Option<String>,
}

/// One turn's fingerprint, bounded in every dimension: at most 3 tool names and
/// [`PROGRESS_TEXT_CHARS`] characters of the model's own words. This is what a
/// host reads to answer "is it working or spinning", so it must never grow into
/// a second copy of the job's transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobProgress {
    pub turn: u32,
    /// Tools the job called on this turn, in call order (first [`PROGRESS_TOOLS`]).
    pub tools: Vec<String>,
    /// First words of the model's text on this turn, whitespace-collapsed.
    pub text: String,
}

/// Characters of the job's own text kept per turn (see [`JobProgress`]).
pub const PROGRESS_TEXT_CHARS: usize = 160;
/// Tool names kept per turn (see [`JobProgress`]).
pub const PROGRESS_TOOLS: usize = 3;

/// Collapse `text` to one line of at most `max` **characters** (not bytes — a
/// Chinese task label cut mid-codepoint would panic the runner).
pub(crate) fn one_line(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(max);
    let mut used = 0;
    for word in text.split_whitespace() {
        // Words are *clipped*, not skipped: a Chinese sentence is one "word",
        // and skipping it would show the host an empty line.
        if used > 0 {
            if used == max {
                break;
            }
            out.push(' ');
            used += 1;
        }
        for c in word.chars() {
            if used == max {
                return out;
            }
            out.push(c);
            used += 1;
        }
    }
    out
}

/// One job's mutable record. Shared (`Arc`) by the registry, the runner and the
/// tools, so progress written by the runner is what the host reads.
pub(crate) struct JobEntry {
    pub id: String,
    pub host_session_id: String,
    /// First line of the prompt, for lists and notices.
    pub label: String,
    pub prompt: String,
    pub tool_names: Vec<String>,
    pub model: String,
    pub provider_label: String,
    pub limits: SubagentLimits,
    pub started_at_ms: u64,
    cancel_tx: watch::Sender<bool>,
    pub(crate) cancel_rx: watch::Receiver<bool>,
    cancel_requested: AtomicBool,
    state: Mutex<SubagentState>,
    spent_tokens: AtomicU64,
    turns: AtomicU32,
    context_tokens: AtomicU64,
    context_window: Option<u64>,
    progress: Mutex<Option<JobProgress>>,
    outcome: Mutex<Option<SubagentOutcome>>,
}

impl JobEntry {
    pub(crate) fn state(&self) -> SubagentState {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn set_state(&self, state: SubagentState) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = state;
    }

    /// One turn done: publish everything a reader can act on *while* it runs —
    /// cumulative spend, turn count, this turn's window occupancy, and what the
    /// turn touched. Called once per turn by the runner, so it is the only
    /// writer of the live fields.
    pub(crate) fn record_progress(
        &self,
        spent_tokens: u64,
        turns: u32,
        context_tokens: u64,
        progress: JobProgress,
    ) {
        self.spent_tokens.store(spent_tokens, Ordering::Relaxed);
        self.turns.store(turns, Ordering::Relaxed);
        self.context_tokens.store(context_tokens, Ordering::Relaxed);
        *self.progress.lock().unwrap_or_else(|e| e.into_inner()) = Some(progress);
    }

    pub(crate) fn spent_tokens(&self) -> u64 {
        self.spent_tokens.load(Ordering::Relaxed)
    }

    pub(crate) fn turns(&self) -> u32 {
        self.turns.load(Ordering::Relaxed)
    }

    /// Trip the job's cancellation signal. Idempotent, and safe after the job
    /// ended (the runner is gone; nothing observes it).
    pub(crate) fn request_cancel(&self) {
        self.cancel_requested.store(true, Ordering::SeqCst);
        let _ = self.cancel_tx.send(true);
    }

    pub(crate) fn is_cancel_requested(&self) -> bool {
        self.cancel_requested.load(Ordering::SeqCst)
    }

    fn set_outcome(&self, outcome: SubagentOutcome) {
        self.set_state(outcome.state);
        *self.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
    }

    fn view(&self) -> SubagentJobView {
        let outcome = self.outcome.lock().unwrap_or_else(|e| e.into_inner());
        SubagentJobView {
            job_id: self.id.clone(),
            state: self.state(),
            label: self.label.clone(),
            prompt: self.prompt.clone(),
            model: self.model.clone(),
            tool_names: self.tool_names.clone(),
            limits: self.limits,
            spent_tokens: self.spent_tokens(),
            turns: self.turns(),
            context_tokens: self.context_tokens.load(Ordering::Relaxed),
            context_window: self.context_window,
            started_at_ms: self.started_at_ms,
            elapsed_ms: now_ms().saturating_sub(self.started_at_ms),
            progress: self
                .progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            result: outcome.as_ref().map(|o| o.text.clone()),
        }
    }
}

/// Why a spawn was refused. Every variant carries the text the model gets —
/// a refusal it cannot act on would just be retried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnError {
    /// No host snapshot for this session (session gone, or spawned outside a
    /// live turn).
    NoHost(String),
    /// 10 jobs already running.
    TooManyJobs(String),
    /// Prompt empty / too long.
    BadPrompt(String),
    /// Tool selection could not be honoured.
    BadTools(String),
}

impl SpawnError {
    pub fn message(&self) -> &str {
        match self {
            Self::NoHost(m) | Self::TooManyJobs(m) | Self::BadPrompt(m) | Self::BadTools(m) => m,
        }
    }
}

/// What `subagent_spawn` asks for, already parsed out of the tool arguments.
#[derive(Debug, Clone)]
pub struct SpawnRequest {
    pub session_id: String,
    pub prompt: String,
    pub tools: Vec<String>,
    pub model: Option<String>,
    pub limits: SubagentLimits,
}

type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Process-wide (per agent) job registry.
#[derive(Clone)]
pub struct SubagentJobManager {
    inner: Arc<Inner>,
}

struct Inner {
    jobs: Mutex<HashMap<String, Arc<JobEntry>>>,
    /// host session id → job ids, in spawn order.
    by_session: Mutex<HashMap<String, Vec<String>>>,
    /// host session id → notices not yet injected into the conversation.
    pending: Mutex<HashMap<String, Vec<SubagentNotice>>>,
    /// host session id → the snapshot the runner works from.
    hosts: Mutex<HashMap<String, Arc<super::SubagentHost>>>,
    /// host session id → idle-wake callback.
    wake: Mutex<HashMap<String, WakeCallback>>,
    /// host session id → retained-SessionState refresh callback (the Desktop
    /// Pending strip). Kept apart from `wake`: a UI refresh must never start a
    /// model turn, and a wake must not depend on a view existing.
    ui_refresh: Mutex<HashMap<String, WakeCallback>>,
    next_id: AtomicU64,
}

impl Default for SubagentJobManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SubagentJobManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                jobs: Mutex::new(HashMap::new()),
                by_session: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                hosts: Mutex::new(HashMap::new()),
                wake: Mutex::new(HashMap::new()),
                ui_refresh: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(0),
            }),
        }
    }

    // ── host wiring ─────────────────────────────────────────────────────

    /// Park the host snapshot the next `subagent_spawn` of this session reads.
    /// Called by the agent loop once per tool round — cheap, and it is what
    /// makes a mid-session model switch visible to new jobs.
    pub fn register_host(&self, session_id: &str, host: Arc<super::SubagentHost>) {
        if let Ok(mut hosts) = self.inner.hosts.lock() {
            hosts.insert(session_id.to_string(), host);
        }
    }

    pub fn unregister_host(&self, session_id: &str) {
        if let Ok(mut hosts) = self.inner.hosts.lock() {
            hosts.remove(session_id);
        }
    }

    /// Idle-wake callback, mirroring `ShellJobManager::register_session_wake`.
    pub fn register_session_wake<F>(&self, session_id: &str, cb: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        if let Ok(mut wake) = self.inner.wake.lock() {
            wake.insert(session_id.to_string(), Arc::new(cb));
        }
    }

    pub fn unregister_session_wake(&self, session_id: &str) {
        if let Ok(mut wake) = self.inner.wake.lock() {
            wake.remove(session_id);
        }
    }

    /// Per-session UI refresh, mirroring `ShellJobManager::register_session_ui`:
    /// the session pushes a retained `SessionState` so the Desktop Pending
    /// strip learns that a job started or ended. Without it a subagent runs
    /// invisibly — the completion notice was the only visible fact, which is
    /// exactly the gap this closes.
    pub fn register_session_ui<F>(&self, session_id: &str, refresh: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        if let Ok(mut hooks) = self.inner.ui_refresh.lock() {
            hooks.insert(session_id.to_string(), Arc::new(refresh));
        }
    }

    pub fn unregister_session_ui(&self, session_id: &str) {
        if let Ok(mut hooks) = self.inner.ui_refresh.lock() {
            hooks.remove(session_id);
        }
    }

    fn bump_ui(&self, session_id: &str) {
        let hook = self
            .inner
            .ui_refresh
            .lock()
            .ok()
            .and_then(|h| h.get(session_id).cloned());
        if let Some(f) = hook {
            f();
        }
    }

    // ── notices ─────────────────────────────────────────────────────────

    pub fn has_pending_notices(&self, session_id: &str) -> bool {
        self.inner
            .pending
            .lock()
            .map(|p| p.get(session_id).is_some_and(|v| !v.is_empty()))
            .unwrap_or(false)
    }

    /// Drain this session's notices. The notice is delivered exactly once:
    /// a job whose notice was already injected is never re-injected.
    pub fn take_notices(&self, session_id: &str) -> Vec<SubagentNotice> {
        self.inner
            .pending
            .lock()
            .ok()
            .and_then(|mut p| p.remove(session_id))
            .unwrap_or_default()
    }

    // ── spawning ────────────────────────────────────────────────────────

    /// Jobs currently running or stopping. Concurrency is measured on this, and
    /// the check happens **before** an id is allocated (design §8).
    pub fn running_count(&self) -> usize {
        self.inner
            .jobs
            .lock()
            .map(|jobs| {
                jobs.values()
                    .filter(|j| !j.state().is_terminal())
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn spawn(&self, req: SpawnRequest) -> Result<SubagentJobView, SpawnError> {
        let host = self
            .inner
            .hosts
            .lock()
            .ok()
            .and_then(|h| h.get(&req.session_id).cloned())
            .ok_or_else(|| {
                SpawnError::NoHost(
                    "Error: subagent_spawn has no host session context, so no tools or \
                     provider could be resolved. Spawn it from a normal agent turn."
                        .to_string(),
                )
            })?;

        super::prompt::validate_prompt(&req.prompt).map_err(SpawnError::BadPrompt)?;

        let subset = resolve_tool_subset(&host.tools, &req.tools).map_err(SpawnError::BadTools)?;
        let tool_names: Vec<String> = subset.iter().map(|t| t.name()).collect();
        let model = req
            .model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| host.model.clone());
        let (cancel_tx, cancel_rx) = watch::channel(false);
        // A different model than the host's means this window is not the job's
        // window, so the percentage stays unknown rather than misleading.
        let context_window = if model == host.model {
            host.context_window
        } else {
            None
        };

        // The cap check, the id allocation and the insert happen under a **single**
        // `jobs` lock. `execute_tools_parallel` dispatches one round's tool calls
        // concurrently, so "count, then insert" let N simultaneous `spawn`s all
        // read the same count and all pass (measured: 11-18 accepted against a
        // cap of 10, each one a paid LLM job).
        let mut jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let running = jobs.values().filter(|j| !j.state().is_terminal()).count();
        if running >= MAX_CONCURRENT_JOBS {
            return Err(SpawnError::TooManyJobs(format!(
                "Error: {running} subagent jobs are already running (limit {MAX_CONCURRENT_JOBS}). \
                 None were queued. Wait for a completion notice, or call subagent_control with \
                 action=result on the job you need before spawning another."
            )));
        }

        let id = format!(
            "sa-{}",
            self.inner.next_id.fetch_add(1, Ordering::SeqCst) + 1
        );
        let entry = Arc::new(JobEntry {
            id: id.clone(),
            host_session_id: req.session_id.clone(),
            label: label_of(&req.prompt),
            prompt: req.prompt.clone(),
            tool_names,
            model,
            provider_label: host.provider_label.clone(),
            limits: req.limits,
            started_at_ms: now_ms(),
            cancel_tx,
            cancel_rx,
            cancel_requested: AtomicBool::new(false),
            state: Mutex::new(SubagentState::Running),
            spent_tokens: AtomicU64::new(0),
            turns: AtomicU32::new(0),
            context_tokens: AtomicU64::new(0),
            context_window,
            progress: Mutex::new(None),
            outcome: Mutex::new(None),
        });

        jobs.insert(id.clone(), Arc::clone(&entry));
        // A session torn down between reading the host snapshot and this insert
        // has no reader left, so publishing the record would strand it in both
        // maps for the life of the process.
        if !self.session_is_live(&req.session_id) {
            jobs.remove(&id);
            return Err(SpawnError::NoHost(
                "Error: the session was closed while this job was being started.".to_string(),
            ));
        }
        drop(jobs);
        if let Ok(mut by_session) = self.inner.by_session.lock() {
            by_session
                .entry(req.session_id.clone())
                .or_default()
                .push(id.clone());
        }

        // The id is published now, so the reader must be able to see the job
        // now — the same instant the tool result names it.
        self.bump_ui(&req.session_id);

        let view = entry.view();
        let specs = tool_specs(&subset);
        let manager = self.clone();
        let job = Arc::clone(&entry);
        tokio::spawn(async move {
            let outcome = runner::run(job.clone(), host, subset, specs).await;
            manager.complete(&job, outcome);
        });

        Ok(view)
    }

    /// A session is live while its host snapshot is parked: no job can exist
    /// without one, and `forget_session` is what removes it.
    fn session_is_live(&self, session_id: &str) -> bool {
        self.inner
            .hosts
            .lock()
            .map(|hosts| hosts.contains_key(session_id))
            .unwrap_or(false)
    }

    /// Registry read for `subagent_control` action=status: one job, or this
    /// session's jobs.
    pub fn status(&self, session_id: &str, job_id: Option<&str>) -> Vec<SubagentJobView> {
        self.jobs_of(session_id, job_id)
    }

    /// Still-running jobs of a session, as the wire projection the Desktop
    /// Pending strip reads. Mirrors `ShellJobManager::list_running_proto`: one
    /// enumeration, projected — never a second source of truth about what is
    /// running (`running_count` and the strip must agree).
    pub fn list_running_proto(
        &self,
        session_id: &str,
    ) -> Vec<acowork_core::mqtt_proto::BackgroundSubagentJob> {
        self.jobs_of(session_id, None)
            .into_iter()
            .filter(|v| !v.state.is_terminal())
            .map(|v| acowork_core::mqtt_proto::BackgroundSubagentJob {
                job_id: v.job_id,
                task: v.label,
                prompt: v.prompt,
                model: v.model,
                tools: v.tool_names,
                started_at_ms: v.started_at_ms,
            })
            .collect()
    }

    /// Registry read for action=result. `None` when the id is unknown or
    /// belongs to another session — a job is never readable across sessions.
    pub fn result(&self, session_id: &str, job_id: &str) -> Option<SubagentJobView> {
        self.jobs_of(session_id, Some(job_id)).into_iter().next()
    }

    fn jobs_of(&self, session_id: &str, job_id: Option<&str>) -> Vec<SubagentJobView> {
        let by_session = self.inner.by_session.lock().ok();
        let ids: Vec<String> = match (by_session, job_id) {
            (_, Some(id)) => vec![id.to_string()],
            (Some(map), None) => map.get(session_id).cloned().unwrap_or_default(),
            (None, None) => Vec::new(),
        };
        let jobs = match self.inner.jobs.lock() {
            Ok(j) => j,
            Err(_) => return Vec::new(),
        };
        ids.iter()
            .filter_map(|id| jobs.get(id))
            .filter(|j| j.host_session_id == session_id)
            .map(|j| j.view())
            .collect()
    }

    // ── cancellation (design §8) ────────────────────────────────────────

    /// Cancel one job. The record stays (its result is still readable); only
    /// the runner is signalled.
    pub fn cancel_job(&self, job_id: &str) {
        let entry = self
            .inner
            .jobs
            .lock()
            .ok()
            .and_then(|jobs| jobs.get(job_id).cloned());
        if let Some(entry) = entry {
            entry.request_cancel();
        }
    }

    /// Cancel one job **as the tool sees it**: the id must belong to the given
    /// session, or nothing happens — a job is never controllable across
    /// sessions. Returns the record as it stands, still `Running`: cancellation
    /// is a signal the runner observes at its next yield point.
    pub fn cancel_for_session(&self, session_id: &str, job_id: &str) -> Option<SubagentJobView> {
        self.result(session_id, job_id)?;
        self.cancel_job(job_id);
        self.result(session_id, job_id)
    }

    /// Host Stop / session teardown: every non-terminal job of the session.
    ///
    /// Cascade, not "background jobs live on their own" (design §8): a Stop the
    /// user pressed must stop the work they can see, and a torn-down session
    /// has no conversation to deliver a notice to.
    pub fn cancel_session(&self, session_id: &str) {
        let ids = self
            .inner
            .by_session
            .lock()
            .ok()
            .and_then(|m| m.get(session_id).cloned())
            .unwrap_or_default();
        for id in ids {
            self.cancel_job(&id);
        }
    }

    /// Drop the crashed-session leftovers: no notifications can be delivered to
    /// a session that is gone.
    pub fn forget_session(&self, session_id: &str) {
        self.cancel_session(session_id);
        // Cancel is a signal; the records are the leak. Each holds its prompt and
        // up to `MAX_RESULT_BYTES` of result for the life of the process, and
        // nothing can ever read them once the session is gone.
        let ids = self
            .inner
            .by_session
            .lock()
            .ok()
            .and_then(|mut m| m.remove(session_id))
            .unwrap_or_default();
        if let Ok(mut jobs) = self.inner.jobs.lock() {
            for id in &ids {
                jobs.remove(id);
            }
        }
        if let Ok(mut wake) = self.inner.wake.lock() {
            wake.remove(session_id);
        }
        if let Ok(mut hooks) = self.inner.ui_refresh.lock() {
            hooks.remove(session_id);
        }
        if let Ok(mut hosts) = self.inner.hosts.lock() {
            hosts.remove(session_id);
        }
        if let Ok(mut pending) = self.inner.pending.lock() {
            pending.remove(session_id);
        }
    }

    // ── completion (runner → host) ──────────────────────────────────────

    /// Record the terminal outcome, queue the notice and poke the host.
    ///
    /// Called once per job by the runner's task. A cancelled job keeps the
    /// result it salvaged, and a late cancellation cannot overwrite a terminal
    /// state — the job stays readable either way.
    fn complete(&self, entry: &Arc<JobEntry>, outcome: SubagentOutcome) {
        if entry.state().is_terminal() {
            return;
        }
        let state = if entry.is_cancel_requested() && outcome.state != SubagentState::Completed {
            SubagentState::Cancelled
        } else {
            outcome.state
        };
        let outcome = SubagentOutcome { state, ..outcome };
        entry.set_outcome(outcome.clone());

        // The record is final now; only delivery is conditional. A job that
        // outlives its session must not queue a notice: no consumer will ever
        // drain it and `pending` is process-lifetime, so it would leak until
        // restart. The host snapshot is the liveness marker — it is parked
        // before a spawn is possible and dropped by `forget_session`.
        if !self.session_is_live(&entry.host_session_id) {
            return;
        }

        let notice = SubagentNotice {
            job_id: entry.id.clone(),
            state,
            label: entry.label.clone(),
            prompt: entry.prompt.clone(),
            model: entry.model.clone(),
            provider: entry.provider_label.clone(),
            spent_tokens: outcome.spent_tokens,
            turns: outcome.turns,
            limits: entry.limits,
            result: outcome.text,
        };
        if let Ok(mut pending) = self.inner.pending.lock() {
            pending
                .entry(entry.host_session_id.clone())
                .or_default()
                .push(notice);
        }
        // The job is no longer running: the strip must drop it in the same
        // push that the completion notice arrives on.
        self.bump_ui(&entry.host_session_id);
        let wake = self
            .inner
            .wake
            .lock()
            .ok()
            .and_then(|w| w.get(&entry.host_session_id).cloned());
        if let Some(wake) = wake {
            wake();
        }
    }
}

/// Turn the requested names into decorated tool instances from the host pool.
///
/// Fails loud, listing what *is* available (design §4): a silently dropped tool
/// surfaces one turn later as "the model inexplicably could not read the file".
pub fn resolve_tool_subset(
    pool: &[Arc<dyn Tool>],
    requested: &[String],
) -> Result<Vec<Arc<dyn Tool>>, String> {
    let available: Vec<String> = pool.iter().map(|t| t.name()).collect();
    let mut out: Vec<Arc<dyn Tool>> = Vec::new();
    for name in requested {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if FORBIDDEN_TOOL_NAMES.contains(&name) {
            return Err(format!(
                "Error: tool '{name}' cannot be given to a subagent (forbidden: {}). \
                 Remove it from the tools list — the job still gets the rest.",
                FORBIDDEN_TOOL_NAMES.join(", ")
            ));
        }
        let Some(tool) = pool.iter().find(|t| t.name() == name) else {
            return Err(format!(
                "Error: tool '{name}' is not available in this session. Nothing was spawned. \
                 Available tools: {}",
                available.join(", ")
            ));
        };
        if !out.iter().any(|t| t.name() == name) {
            out.push(Arc::clone(tool));
        }
    }
    Ok(out)
}

/// The provider-facing `tools` array, serialized the same way the host builds
/// its own (`serde_json::to_value(tool.spec())`).
pub(crate) fn tool_specs(tools: &[Arc<dyn Tool>]) -> Vec<serde_json::Value> {
    tools
        .iter()
        .filter_map(|t| serde_json::to_value(t.spec()).ok())
        .collect()
}

/// One-line echo of the prompt for lists and notices.
fn label_of(prompt: &str) -> String {
    let first = prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let trimmed = first.trim();
    if trimmed.chars().count() <= 120 {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(117).collect();
        format!("{head}...")
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::tools::traits::{ToolResult, ToolSpec};
    use async_trait::async_trait;
    use serde_json::Value;

    /// The status line is one line by construction: the host reads it in a
    /// tool result, and a Chinese task sentence has no spaces to break on.
    #[test]
    fn one_line_flattens_and_clips_cjk_without_splitting_a_codepoint() {
        assert_eq!(one_line("  two
 words  ", 40), "two words");
        assert_eq!(one_line("中文字符一行没有空格", 5), "中文字符一");
        assert_eq!(one_line("", 10), "");
        assert_eq!(one_line("abc", 0), "");
    }

    struct NamedTool(&'static str);

    #[async_trait]
    impl Tool for NamedTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.0.to_string(),
                description: "test".to_string(),
                input_schema: serde_json::json!({"type": "object", "properties": {}}),
            }
        }
        async fn execute(
            &self,
            _params: Value,
            _work_dir: Option<&str>,
        ) -> acowork_core::error::Result<ToolResult> {
            Ok(ToolResult {
                ok: true,
                content: String::new(),
                content_parts: None,
                error: None,
                token_usage: None,
            })
        }
    }

    fn pool(names: &[&'static str]) -> Vec<Arc<dyn Tool>> {
        names
            .iter()
            .map(|n| Arc::new(NamedTool(n)) as Arc<dyn Tool>)
            .collect()
    }

    #[test]
    fn subset_keeps_order_dedupes_and_reuses_host_instances() {
        let pool = pool(&["file_read", "shell"]);
        let subset = resolve_tool_subset(
            &pool,
            &[
                "shell".to_string(),
                "file_read".to_string(),
                "shell".to_string(),
            ],
        )
        .expect("valid subset");
        let names: Vec<String> = subset.iter().map(|t| t.name()).collect();
        assert_eq!(names, vec!["shell".to_string(), "file_read".to_string()]);
        assert!(
            Arc::ptr_eq(&subset[0], &pool[1]),
            "the host's decorated instance must be reused, not rebuilt"
        );
    }

    #[test]
    fn forbidden_tool_is_refused_by_name() {
        let pool = pool(&["file_read", "subagent_spawn"]);
        let err = match resolve_tool_subset(&pool, &["subagent_spawn".to_string()]) {
            Ok(_) => panic!("must refuse"),
            Err(e) => e,
        };
        assert!(err.contains("subagent_spawn") && err.contains("forbidden"));
    }

    #[test]
    fn unknown_tool_lists_what_is_available() {
        let pool = pool(&["file_read"]);
        let err = match resolve_tool_subset(&pool, &["nope".to_string()]) {
            Ok(_) => panic!("must refuse"),
            Err(e) => e,
        };
        assert!(err.contains("not available") && err.contains("file_read"));
    }

    #[test]
    fn guards_are_runaway_thresholds_not_planning_values() {
        let l = SubagentLimits::default();
        // A realistic heavy job: ~100 tool rounds over a 200k window. The
        // guards must be far above it, or they fire on working jobs — the
        // failure the first release shipped (jobs died at ~5 turns).
        assert!(
            l.max_turns >= 400,
            "turn guard {} is in planning range, not runaway range",
            l.max_turns
        );
        assert!(
            l.max_tokens >= 100 * crate::config::DEFAULT_CONTEXT_WINDOW,
            "token guard {} cannot pay for 100 full-context turns",
            l.max_tokens
        );
        assert!(
            l.wall_clock_ms >= 2 * 60 * 60 * 1000,
            "wall clock {} is a planning value",
            l.wall_clock_ms
        );
        assert_eq!(l.work_turns(), l.max_turns - 1);
        assert!(l.work_tokens() < l.max_tokens);
    }

    /// The turn guard IS the platform's own definition of "runaway"
    /// (`RuntimeConfig::max_iterations`), written as a literal because a
    /// `const` cannot read a config default. Drift on either side fails here.
    #[test]
    fn the_turn_guard_equals_the_foreground_loop_iteration_limit() {
        assert_eq!(
            DEFAULT_MAX_TURNS,
            crate::config::RuntimeConfig::default().max_iterations,
            "a subagent must not get a smaller runaway allowance than the loop that spawned it"
        );
    }

    #[test]
    fn notice_text_labels_an_incomplete_result() {
        let notice = SubagentNotice {
            job_id: "sa-1".to_string(),
            state: SubagentState::HardKilled,
            label: "summarize".to_string(),
            prompt: "summarize the diff".to_string(),
            model: "m".to_string(),
            provider: "p".to_string(),
            spent_tokens: 10,
            turns: 2,
            limits: SubagentLimits::default(),
            result: "partial".to_string(),
        };
        let text = notice.format_text();
        assert!(text.starts_with("[subagent stopped early]"));
        assert!(text.contains("guards=["));
        assert!(text.contains("--- result ---\npartial"));
    }

    #[test]
    fn label_is_the_first_non_empty_line_truncated() {
        assert_eq!(label_of("\n\n  do the thing  \nrest"), "do the thing");
        let long = "y".repeat(200);
        let label = label_of(&long);
        assert_eq!(label.chars().count(), 120);
        assert!(label.ends_with("..."));
    }
}