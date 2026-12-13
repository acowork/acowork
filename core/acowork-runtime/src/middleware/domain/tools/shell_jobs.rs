//! ADR-126: shell soft-yield job registry.
//!
//! Owns process lifetime after a shell tool call soft-yields: process-level
//! tee into a runtime-managed log file, hard-kill ceiling, await / pattern
//! wait, and pending completion notices for the LLM (conversation injection,
//! not MQTT).

#[cfg(test)]
use regex::Regex;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Soft-yield default when the LLM omits `block_until_ms` (ADR-126 D2).
pub const DEFAULT_BLOCK_UNTIL_MS: u64 = 30_000;

/// JSONL / MQTT `metadata.type` for a soft-yield completion notice (ADR-126).
/// Desktop remaps this to a folded system card — never a human bubble.
pub const META_TYPE_SHELL_JOB_COMPLETED: &str = "shell_job_completed";

/// Output file size watermark (ADR-126 §10): further body writes are dropped.
pub const MAX_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;

/// How often the await / foreground poll checks process status.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobEndReason {
    Exited,
    HardKill,
    Cancelled,
}

impl JobEndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exited => "exited",
            Self::HardKill => "hard_kill",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompletionNotice {
    pub job_id: String,
    pub exit_code: Option<i32>,
    pub reason: JobEndReason,
    pub output_path: String,
    pub summary: String,
    pub command: String,
}

#[derive(Debug)]
struct JobInner {
    id: String,
    session_id: String,
    command: String,
    output_path: PathBuf,
    pid: u32,
    started: Instant,
    #[allow(dead_code)] // stamped into the log header for operators
    started_unix_ms: u64,
    /// Shared body buffer (no header/footer) for pattern matching + await tails.
    body: Arc<Mutex<Vec<u8>>>,
    body_truncated: Arc<AtomicBool>,
    /// Mid-flight log handle — `None` until soft-yield materializes the file.
    log_file: Arc<Mutex<Option<File>>>,
    file_bytes: Arc<AtomicU64>,
    /// True once the runtime log exists on disk (async path only).
    log_on_disk: AtomicBool,
    child: Mutex<Option<Child>>,
    ended: Mutex<Option<EndedState>>,
    /// Set when a consumer already returned the terminal state (e.g. tests).
    consumed: AtomicBool,
    /// Foreground wait still owns the job; Drop of the guard kills unless disarmed.
    foreground: AtomicBool,
}

#[derive(Debug, Clone)]
struct EndedState {
    exit_code: Option<i32>,
    reason: JobEndReason,
    #[allow(dead_code)] // persisted in the log footer
    elapsed_ms: u64,
}

/// Outcome of a foreground shell run (ADR-126 §4.1).
#[derive(Debug)]
pub enum ShellRunOutcome {
    /// Finished in the foreground window — result is inline only; no durable log.
    Completed {
        job_id: String,
        pid: u32,
        exit_code: Option<i32>,
        content: String,
        pty: bool,
        redirect_warning: bool,
    },
    /// Soft-yielded / async — ephemeral mid-flight log at `output_path`.
    Yielded {
        job_id: String,
        output_path: PathBuf,
        pid: u32,
        content: String,
        pty: bool,
        redirect_warning: bool,
    },
}

pub struct ShellSpawnRequest {
    pub session_id: String,
    pub shell_path: String,
    pub shell_arg: String,
    pub command: String,
    pub work_dir: String,
    pub tool_name: String,
    pub block_until: Duration,
    pub hard_kill: Duration,
}

/// Process-wide (per AgentCore) job registry.
#[derive(Clone)]
pub struct ShellJobManager {
    inner: Arc<ShellJobManagerInner>,
}

struct ShellJobManagerInner {
    jobs: Mutex<HashMap<String, Arc<JobInner>>>,
    /// session_id → notices not yet injected into conversation.
    pending: Mutex<HashMap<String, Vec<CompletionNotice>>>,
    seq: AtomicU64,
    /// session_id → refresh callback (pushes retained SessionState for Desktop).
    ui_refresh: Mutex<HashMap<String, Arc<dyn Fn() + Send + Sync>>>,
    /// session_id → idle-wake callback (`SessionMessage::ShellJobsCompleted`).
    /// Busy sessions still get LLM visibility via `inject_shell_job_completions`.
    wake: Mutex<HashMap<String, Arc<dyn Fn() + Send + Sync>>>,
    /// `{work_dir}/logs/shell-jobs` — lives under Runtime `logs` so ADR-123
    /// cache report/cleanup covers orphan mid-flight files (D13).
    jobs_root: PathBuf,
}

/// Snapshot of a still-running background job for `SessionState` (ADR-126 D11).
#[derive(Debug, Clone)]
pub struct RunningShellJob {
    pub job_id: String,
    pub command: String,
    pub output_path: String,
    pub pid: u32,
    pub started_at_ms: u64,
}

impl ShellJobManager {
    /// `work_dir` is this Runtime instance's data root; shell-job logs land
    /// under `{work_dir}/logs/shell-jobs` (folded into ADR-123 `logs`).
    pub fn new(work_dir: impl AsRef<Path>) -> Self {
        Self {
            inner: Arc::new(ShellJobManagerInner {
                jobs: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                seq: AtomicU64::new(0),
                ui_refresh: Mutex::new(HashMap::new()),
                wake: Mutex::new(HashMap::new()),
                jobs_root: work_dir.as_ref().join("logs").join("shell-jobs"),
            }),
        }
    }

    /// Register a per-session UI refresh hook (retained SessionState push).
    pub fn register_session_ui(
        &self,
        session_id: &str,
        refresh: impl Fn() + Send + Sync + 'static,
    ) {
        self.inner
            .ui_refresh
            .lock()
            .unwrap()
            .insert(session_id.to_string(), Arc::new(refresh));
    }

    pub fn unregister_session_ui(&self, session_id: &str) {
        self.inner.ui_refresh.lock().unwrap().remove(session_id);
    }

    /// Register idle-wake: SessionTask should start a turn when a job ends
    /// while the session is Idle (ADR-126 D8).
    pub fn register_session_wake(
        &self,
        session_id: &str,
        wake: impl Fn() + Send + Sync + 'static,
    ) {
        self.inner
            .wake
            .lock()
            .unwrap()
            .insert(session_id.to_string(), Arc::new(wake));
    }

    pub fn unregister_session_wake(&self, session_id: &str) {
        self.inner.wake.lock().unwrap().remove(session_id);
    }

    fn bump_ui(&self, session_id: &str) {
        let hook = self
            .inner
            .ui_refresh
            .lock()
            .unwrap()
            .get(session_id)
            .cloned();
        if let Some(f) = hook {
            f();
        }
    }

    fn request_wake(&self, session_id: &str) {
        let hook = self.inner.wake.lock().unwrap().get(session_id).cloned();
        if let Some(f) = hook {
            f();
        }
    }

    /// Still-running (not ended) jobs for a session — Desktop Pending Jobs.
    pub fn list_running(&self, session_id: &str) -> Vec<RunningShellJob> {
        let map = self.inner.jobs.lock().unwrap();
        map.values()
            .filter(|j| j.session_id == session_id && j.ended.lock().unwrap().is_none())
            // Foreground-owned jobs are still the in-flight toolcall — not
            // "background pending" for the turn-end strip.
            .filter(|j| !j.foreground.load(Ordering::SeqCst))
            .map(|j| RunningShellJob {
                job_id: j.id.clone(),
                command: j.command.clone(),
                output_path: j.output_path.display().to_string(),
                pid: j.pid,
                started_at_ms: j.started_unix_ms,
            })
            .collect()
    }

    pub fn list_running_proto(
        &self,
        session_id: &str,
    ) -> Vec<acowork_core::mqtt_proto::BackgroundShellJob> {
        self.list_running(session_id)
            .into_iter()
            .map(|j| acowork_core::mqtt_proto::BackgroundShellJob {
                job_id: j.job_id,
                command: j.command,
                output_path: j.output_path,
                pid: j.pid,
                started_at_ms: j.started_at_ms,
            })
            .collect()
    }

    fn next_id(&self) -> String {
        let n = self.inner.seq.fetch_add(1, Ordering::Relaxed) + 1;
        format!("sh-{n}")
    }

    pub(crate) fn jobs_root(&self) -> PathBuf {
        self.inner.jobs_root.clone()
    }

    /// Spawn, capture in memory, wait up to `block_until`, then either
    /// complete inline (no durable log) or soft-yield (materialize log).
    pub async fn run_foreground(&self, req: ShellSpawnRequest) -> std::io::Result<ShellRunOutcome> {
        let redirect_warning = looks_like_stdout_redirect(&req.command);
        let job_id = self.next_id();
        // Path reserved for async materialization — file is NOT created yet.
        let output_path = self
            .jobs_root()
            .join(sanitize_path_component(&req.session_id))
            .join(format!("{job_id}.log"));

        let started = Instant::now();
        let started_unix_ms = system_time_ms();

        let mut cmd = Command::new(&req.shell_path);
        cmd.arg(&req.shell_arg)
            .arg(&req.command)
            .current_dir(&req.work_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if req.tool_name == "bash" {
            cmd.env("MSYSTEM", "MINGW64");
            cmd.env("CHERE_INVOKING", "1");
        }

        // New process group so hard-kill / cancel can reap the whole tree.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                cmd.pre_exec(|| {
                    // Put the child in its own process group (pgid = pid).
                    if libc::setpgid(0, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
        }

        let mut child = cmd.spawn()?;
        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let body = Arc::new(Mutex::new(Vec::new()));
        let body_truncated = Arc::new(AtomicBool::new(false));
        let file_bytes = Arc::new(AtomicU64::new(0));
        // Lazy log: None until sync window expires → soft-yield / async.
        let log_file: Arc<Mutex<Option<File>>> = Arc::new(Mutex::new(None));

        if let Some(out) = stdout {
            spawn_reader(
                out,
                Arc::clone(&log_file),
                Arc::clone(&body),
                Arc::clone(&file_bytes),
                Arc::clone(&body_truncated),
            );
        }
        if let Some(err) = stderr {
            spawn_reader(
                err,
                Arc::clone(&log_file),
                Arc::clone(&body),
                Arc::clone(&file_bytes),
                Arc::clone(&body_truncated),
            );
        }

        let job = Arc::new(JobInner {
            id: job_id.clone(),
            session_id: req.session_id.clone(),
            command: req.command.clone(),
            output_path: output_path.clone(),
            pid,
            started,
            started_unix_ms,
            body: Arc::clone(&body),
            body_truncated: Arc::clone(&body_truncated),
            log_file: Arc::clone(&log_file),
            file_bytes: Arc::clone(&file_bytes),
            log_on_disk: AtomicBool::new(false),
            child: Mutex::new(Some(child)),
            ended: Mutex::new(None),
            consumed: AtomicBool::new(false),
            foreground: AtomicBool::new(true),
        });

        {
            let mut map = self.inner.jobs.lock().unwrap();
            map.insert(job_id.clone(), Arc::clone(&job));
        }

        // Kill-on-drop while still in the foreground wait.
        let guard = ForegroundKillGuard {
            manager: self.clone(),
            job: Arc::clone(&job),
            armed: true,
        };

        let hard_kill_at = started + req.hard_kill;
        let yield_at = started + req.block_until.min(req.hard_kill);

        let outcome = loop {
            if let Some(ended) = self.poll_once(&job)? {
                let content = body_as_text(&job);
                break ShellRunOutcome::Completed {
                    job_id: job_id.clone(),
                    pid,
                    exit_code: ended.exit_code,
                    content,
                    pty: false,
                    redirect_warning,
                };
            }

            let now = Instant::now();
            // Soft-yield BEFORE hard-kill when the sync window is up (ADR-126 D2).
            // If block_until was clamped to hard_kill, yielding still returns the
            // async shape; supervise_background then applies the hard-kill ceiling
            // (possibly with ~0 remaining). Checking hard-kill first would kill
            // inline and skip soft-yield entirely on that boundary.
            if now >= yield_at {
                materialize_job_log(&job)?;
                break ShellRunOutcome::Yielded {
                    job_id: job_id.clone(),
                    output_path: output_path.clone(),
                    pid,
                    content: body_as_text(&job),
                    pty: false,
                    redirect_warning,
                };
            }

            if now >= hard_kill_at {
                self.finish_job(&job, JobEndReason::HardKill)?;
                let content = body_as_text(&job);
                let ended = job.ended.lock().unwrap().clone();
                break ShellRunOutcome::Completed {
                    job_id: job_id.clone(),
                    pid,
                    exit_code: ended.as_ref().and_then(|e| e.exit_code),
                    content,
                    pty: false,
                    redirect_warning,
                };
            }

            tokio::time::sleep(POLL_INTERVAL).await;
        };

        match &outcome {
            ShellRunOutcome::Completed { job_id, .. } => {
                // Disarm: process already reaped / killed inside finish/poll.
                guard.disarm();
                // Foreground tool result already delivered the outcome — drop
                // the registry entry (ADR-126 per-session reap). No log file.
                self.remove_job(job_id);
            }
            ShellRunOutcome::Yielded { .. } => {
                guard.disarm();
                job.foreground.store(false, Ordering::SeqCst);
                // Desktop Pending Jobs strip: now visible as background.
                self.bump_ui(&job.session_id);
                // Keep supervising until exit or hard-kill.
                let mgr = self.clone();
                let job_bg = Arc::clone(&job);
                let hard_left = hard_kill_at.saturating_duration_since(Instant::now());
                tokio::spawn(async move {
                    mgr.supervise_background(job_bg, hard_left).await;
                });
            }
        }

        Ok(outcome)
    }

    async fn supervise_background(&self, job: Arc<JobInner>, hard_left: Duration) {
        let deadline = Instant::now() + hard_left;
        loop {
            match self.poll_once(&job) {
                Ok(Some(_)) => return,
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(job_id = %job.id, error = %e, "shell job poll failed");
                    let _ = self.finish_job(&job, JobEndReason::HardKill);
                    return;
                }
            }
            if Instant::now() >= deadline {
                let _ = self.finish_job(&job, JobEndReason::HardKill);
                return;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    fn poll_once(&self, job: &Arc<JobInner>) -> std::io::Result<Option<EndedState>> {
        if let Some(ended) = job.ended.lock().unwrap().clone() {
            return Ok(Some(ended));
        }
        let mut slot = job.child.lock().unwrap();
        let Some(child) = slot.as_mut() else {
            return Ok(job.ended.lock().unwrap().clone());
        };
        match child.try_wait()? {
            Some(status) => {
                let code = status.code();
                // Reap fully.
                let _ = slot.take();
                drop(slot);
                let ended = self.mark_ended(job, code, JobEndReason::Exited)?;
                Ok(Some(ended))
            }
            None => Ok(None),
        }
    }

    fn mark_ended(
        &self,
        job: &Arc<JobInner>,
        exit_code: Option<i32>,
        reason: JobEndReason,
    ) -> std::io::Result<EndedState> {
        let elapsed_ms = job.started.elapsed().as_millis() as u64;
        let ended = EndedState {
            exit_code,
            reason,
            elapsed_ms,
        };
        {
            let mut guard = job.ended.lock().unwrap();
            if guard.is_some() {
                return Ok(guard.clone().unwrap());
            }
            *guard = Some(ended.clone());
        }
        // Footer only when a durable async log was materialized (sync inline
        // completions never create a file).
        if job.log_on_disk.load(Ordering::SeqCst) {
            // Release the writer handle so append footer can open the path.
            let _ = job.log_file.lock().unwrap().take();
            let _ = write_footer(
                &job.output_path,
                exit_code,
                elapsed_ms,
                reason,
                job.body_truncated.load(Ordering::Relaxed),
            );
        }
        // D8: only background jobs that the model has not already observed
        // get a completion notice. Foreground completion is delivered inline
        // by the shell tool result — treat that as consumed (falsifiability #7).
        let mut should_wake = false;
        if job.foreground.load(Ordering::SeqCst) {
            job.consumed.store(true, Ordering::SeqCst);
        } else if !job.consumed.load(Ordering::SeqCst) {
            self.queue_completion(job, &ended);
            // LLM must see the outcome: busy → next-iteration inject;
            // idle → SessionTask wake turn (ADR-126 D8).
            should_wake = true;
        }
        // Job left the running set (or never entered it) — refresh Desktop.
        if !job.foreground.load(Ordering::SeqCst) {
            self.bump_ui(&job.session_id);
        }
        if should_wake {
            self.request_wake(&job.session_id);
        }
        Ok(ended)
    }

    fn remove_job(&self, job_id: &str) {
        let mut map = self.inner.jobs.lock().unwrap();
        map.remove(job_id);
    }

    #[cfg(test)]
    fn has_job(&self, job_id: &str) -> bool {
        self.inner.jobs.lock().unwrap().contains_key(job_id)
    }

    fn finish_job(&self, job: &Arc<JobInner>, reason: JobEndReason) -> std::io::Result<EndedState> {
        if let Some(ended) = job.ended.lock().unwrap().clone() {
            return Ok(ended);
        }
        let mut slot = job.child.lock().unwrap();
        if let Some(mut child) = slot.take() {
            kill_process_group(job.pid, &mut child);
            let status = child.wait()?;
            drop(slot);
            self.mark_ended(job, status.code(), reason)
        } else {
            drop(slot);
            self.mark_ended(job, None, reason)
        }
    }

    fn queue_completion(&self, job: &Arc<JobInner>, ended: &EndedState) {
        // Same head+tail budget as sync shell ToolResult — completion notice
        // IS the async result, so errors at the end must survive (not a
        // head-only 2KB preview that drops clippy/cargo failure tails).
        let (summary, _truncated) = crate::middleware::domain::tools::output::truncate_head_tail_output(
            &body_as_text(job),
            crate::middleware::domain::tools::output::MAX_SHELL_HEAD_BYTES,
            crate::middleware::domain::tools::output::MAX_SHELL_TAIL_BYTES,
        );
        let notice = CompletionNotice {
            job_id: job.id.clone(),
            exit_code: ended.exit_code,
            reason: ended.reason,
            output_path: job.output_path.display().to_string(),
            summary,
            command: job.command.clone(),
        };
        let mut pending = self.inner.pending.lock().unwrap();
        pending
            .entry(job.session_id.clone())
            .or_default()
            .push(notice);
    }

    /// True when unconsumed completion notices are waiting for this session.
    pub fn has_pending_completions(&self, session_id: &str) -> bool {
        self.inner
            .pending
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|v| !v.is_empty())
    }

    /// Drain completion notices for a session (ADR-126 D8).
    ///
    /// Reaps registry entries but **keeps** ephemeral logs on disk until
    /// [`Self::discard_completion_logs`] — callers must persist the notice
    /// into conversation first, then discard, so a crash mid-inject does not
    /// lose both the notice and the mid-flight capture.
    pub fn take_completions(&self, session_id: &str) -> Vec<CompletionNotice> {
        let notices = {
            let mut pending = self.inner.pending.lock().unwrap();
            pending.remove(session_id).unwrap_or_default()
        };
        for notice in &notices {
            self.remove_job(&notice.job_id);
        }
        notices
    }

    /// Delete ephemeral logs after the completion notices are durable
    /// (history + JSONL). Safe to call more than once.
    pub fn discard_completion_logs(notices: &[CompletionNotice]) {
        for notice in notices {
            delete_job_log(Path::new(&notice.output_path));
        }
    }

    pub fn format_completion_system_text(notice: &CompletionNotice) -> String {
        format!(
            "[shell job finished] job_id={} reason={} exit_code={} command={}\n\
             This notice IS the async tool result (same head 4KB + tail 1KB \
             budget as a sync shell ToolResult) — do NOT file_read any runtime \
             shell-jobs log (it is ephemeral and discarded after this notice).\n\
             Note: exit_code is the shell pipeline status; a trailing `| tail` \
             without `set -o pipefail` can report 0 even when the left-hand \
             command failed — trust the output body for errors.\n\
             --- output (head + tail) ---\n{}",
            notice.job_id,
            notice.reason.as_str(),
            notice
                .exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "unknown".into()),
            notice.command,
            notice.summary
        )
    }

    fn session_jobs_dir(&self, session_id: &str) -> PathBuf {
        self.jobs_root().join(sanitize_path_component(session_id))
    }

    /// Test-only await helper. Production uses completion notices (ADR-126 D6 —
    /// `shell_await` removed); gated so library builds stay warning-clean.
    #[cfg(test)]
    pub(crate) async fn await_job(
        &self,
        job_id: Option<&str>,
        block_until: Duration,
        pattern: Option<&str>,
    ) -> AwaitResult {
        if job_id.is_none() {
            // Pure cancellable sleep.
            tokio::time::sleep(block_until).await;
            return AwaitResult::Slept {
                block_until_ms: block_until.as_millis() as u64,
            };
        }
        let job_id = job_id.unwrap();
        let job = {
            let map = self.inner.jobs.lock().unwrap();
            map.get(job_id).cloned()
        };
        let Some(job) = job else {
            return AwaitResult::Error {
                message: format!("Unknown shell job_id: {job_id}"),
            };
        };

        let compiled = match pattern {
            Some(p) if !p.is_empty() => match Regex::new(p) {
                Ok(r) => Some(r),
                Err(e) => {
                    return AwaitResult::Error {
                        message: format!("Invalid pattern regex: {e}"),
                    };
                }
            },
            _ => None,
        };

        let deadline = Instant::now() + block_until;
        let mut last_len = 0usize;
        loop {
            if let Ok(Some(ended)) = self.poll_once(&job) {
                job.consumed.store(true, Ordering::SeqCst);
                // Drop a pending notice if we raced the background supervisor.
                self.drop_pending_notice(&job.session_id, &job.id);
                let output_path = job.output_path.display().to_string();
                let result = AwaitResult::Exited {
                    job_id: job.id.clone(),
                    exit_code: ended.exit_code,
                    reason: ended.reason,
                    output_path: output_path.clone(),
                    content: body_as_text(&job),
                    pattern_matched: false,
                };
                // Terminal state returned inline — reap registry + discard log
                // (await already carries content; log must not become a toolresult).
                self.remove_job(&job.id);
                delete_job_log(Path::new(&output_path));
                return result;
            }

            let body_text = body_as_text(&job);
            if let Some(re) = &compiled
                && re.is_match(&body_text)
            {
                return AwaitResult::Running {
                    job_id: job.id.clone(),
                    output_path: job.output_path.display().to_string(),
                    content: body_text,
                    pattern_matched: true,
                    pid: job.pid,
                    running_for_ms: job.started.elapsed().as_millis() as u64,
                };
            }

            // Emit incremental content when the buffer grows (helps the model).
            let _ = body_text.len().saturating_sub(last_len);
            last_len = body_text.len();

            if Instant::now() >= deadline {
                return AwaitResult::Running {
                    job_id: job.id.clone(),
                    output_path: job.output_path.display().to_string(),
                    content: body_text,
                    pattern_matched: false,
                    pid: job.pid,
                    running_for_ms: job.started.elapsed().as_millis() as u64,
                };
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    #[cfg(test)]
    fn drop_pending_notice(&self, session_id: &str, job_id: &str) {
        let mut pending = self.inner.pending.lock().unwrap();
        if let Some(list) = pending.get_mut(session_id) {
            list.retain(|n| n.job_id != job_id);
            if list.is_empty() {
                pending.remove(session_id);
            }
        }
    }

    /// Kill a job because the foreground tool call was cancelled (ADR-045).
    pub fn cancel_job(&self, job_id: &str) {
        let job = {
            let map = self.inner.jobs.lock().unwrap();
            map.get(job_id).cloned()
        };
        if let Some(job) = job {
            let _ = self.finish_job(&job, JobEndReason::Cancelled);
        }
    }

    /// Session teardown: cancel every still-running job for this session,
    /// reap registry entries, and wipe the ephemeral `shell-jobs/{session}/`
    /// directory so runtime logs never outlive the session.
    pub fn cancel_session(&self, session_id: &str) {
        let jobs: Vec<Arc<JobInner>> = {
            let map = self.inner.jobs.lock().unwrap();
            map.values()
                .filter(|j| j.session_id == session_id)
                .cloned()
                .collect()
        };
        for job in &jobs {
            if job.ended.lock().unwrap().is_none() {
                let _ = self.finish_job(job, JobEndReason::Cancelled);
            }
        }
        {
            let mut pending = self.inner.pending.lock().unwrap();
            pending.remove(session_id);
        }
        // Reap all session entries (running or already ended).
        {
            let mut map = self.inner.jobs.lock().unwrap();
            map.retain(|_, j| j.session_id != session_id);
        }
        // Ephemeral logs: wipe the whole session dir (running + completed).
        let session_dir = self.session_jobs_dir(session_id);
        if session_dir.exists() {
            let _ = std::fs::remove_dir_all(&session_dir);
        }
        // Refresh while the hook is still registered (empty list), then drop it.
        self.bump_ui(session_id);
        self.unregister_session_ui(session_id);
        self.unregister_session_wake(session_id);
    }
}

#[cfg(test)]
#[derive(Debug)]
pub enum AwaitResult {
    Slept {
        block_until_ms: u64,
    },
    Running {
        job_id: String,
        output_path: String,
        content: String,
        pattern_matched: bool,
        pid: u32,
        running_for_ms: u64,
    },
    Exited {
        job_id: String,
        exit_code: Option<i32>,
        reason: JobEndReason,
        output_path: String,
        content: String,
        pattern_matched: bool,
    },
    Error {
        message: String,
    },
}

/// While armed, dropping kills the job (foreground cancel / panic path).
struct ForegroundKillGuard {
    manager: ShellJobManager,
    job: Arc<JobInner>,
    armed: bool,
}

impl ForegroundKillGuard {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for ForegroundKillGuard {
    fn drop(&mut self) {
        if self.armed && self.job.ended.lock().unwrap().is_none() {
            let _ = self.manager.finish_job(&self.job, JobEndReason::Cancelled);
        }
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    mut reader: R,
    log_file: Arc<Mutex<Option<File>>>,
    body: Arc<Mutex<Vec<u8>>>,
    file_bytes: Arc<AtomicU64>,
    truncated: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    if let Ok(mut slot) = log_file.lock()
                        && let Ok(mut b) = body.lock()
                    {
                        append_capped_chunk(
                            chunk,
                            slot.as_mut(),
                            &mut b,
                            &file_bytes,
                            &truncated,
                            MAX_OUTPUT_BYTES,
                        );
                        if let Some(f) = slot.as_mut() {
                            let _ = f.flush();
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });
}

/// Append `chunk` to optional file + body, dropping bytes past `max_bytes`.
///
/// When `file` is `None` (sync foreground, log not yet materialized), only
/// the in-memory body grows — readers still drain the pipe.
fn append_capped_chunk(
    chunk: &[u8],
    file: Option<&mut File>,
    body: &mut Vec<u8>,
    file_bytes: &AtomicU64,
    truncated: &AtomicBool,
    max_bytes: u64,
) {
    let n = chunk.len();
    if let Some(file) = file {
        let already = file_bytes.load(Ordering::Relaxed);
        if already >= max_bytes {
            truncated.store(true, Ordering::Relaxed);
        } else {
            let room = (max_bytes - already) as usize;
            let to_write = n.min(room);
            if to_write > 0 {
                let _ = file.write_all(&chunk[..to_write]);
                file_bytes.fetch_add(to_write as u64, Ordering::Relaxed);
            }
            if to_write < n {
                truncated.store(true, Ordering::Relaxed);
            }
        }
    }
    if body.len() as u64 >= max_bytes {
        truncated.store(true, Ordering::Relaxed);
    } else {
        let room = (max_bytes as usize).saturating_sub(body.len());
        body.extend_from_slice(&chunk[..n.min(room)]);
        if n > room {
            truncated.store(true, Ordering::Relaxed);
        }
    }
}

/// Delete an ephemeral job log. Best-effort: ignore missing / busy paths.
fn delete_job_log(path: &Path) {
    if path.as_os_str().is_empty() {
        return;
    }
    let _ = std::fs::remove_file(path);
}

/// Create the mid-flight runtime log at soft-yield / async start: header +
/// body captured so far. Subsequent reader chunks append via `log_file`.
/// The file is discarded after the completion notice (or session teardown).
fn materialize_job_log(job: &JobInner) -> std::io::Result<()> {
    if job.log_on_disk.load(Ordering::SeqCst) {
        return Ok(());
    }
    if let Some(parent) = job.output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&job.output_path)?;
    writeln!(
        f,
        "---\njob_id: {}\npid: {}\nstarted_at_ms: {}\npty: false\ncommand: {}\n---\n",
        job.id,
        job.pid,
        job.started_unix_ms,
        job.command.replace('\n', "\\n")
    )?;
    // Hold body + file slot together so we do not double-write a chunk that
    // lands between copy and install.
    let mut slot = job.log_file.lock().unwrap();
    let body = job.body.lock().unwrap();
    let to_write = if body.len() as u64 > MAX_OUTPUT_BYTES {
        job.body_truncated.store(true, Ordering::Relaxed);
        &body[..MAX_OUTPUT_BYTES as usize]
    } else {
        &body[..]
    };
    f.write_all(to_write)?;
    f.flush()?;
    job.file_bytes
        .store(to_write.len() as u64, Ordering::Relaxed);
    *slot = Some(f);
    job.log_on_disk.store(true, Ordering::SeqCst);
    Ok(())
}

fn write_footer(
    path: &Path,
    exit_code: Option<i32>,
    elapsed_ms: u64,
    reason: JobEndReason,
    truncated: bool,
) -> std::io::Result<()> {
    let mut f = OpenOptions::new().append(true).open(path)?;
    let code = exit_code
        .map(|c| c.to_string())
        .unwrap_or_else(|| "unknown".into());
    let ended_ms = system_time_ms();
    writeln!(
        f,
        "\n---\nexit_code: {code}\nelapsed_ms: {elapsed_ms}\nended_at_ms: {ended_ms}\nreason: {}\ntruncated: {truncated}\n---\n",
        reason.as_str()
    )?;
    f.flush()
}

fn body_as_text(job: &JobInner) -> String {
    let bytes = job.body.lock().unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

fn system_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sanitize_path_component(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Heuristic: whole-command stdout redirect may empty the capture stream (D10).
pub fn looks_like_stdout_redirect(command: &str) -> bool {
    // Match `>` / `1>` not preceded by `2` (stderr) and not `>>` alone as append
    // still redirects stdout. Exclude `2>&1` which merges into the pipe.
    let normalized = command.replace("2>&1", "");
    normalized.contains('>')
}

fn kill_process_group(pid: u32, child: &mut Child) {
    #[cfg(unix)]
    {
        let _ = pid;
        // Kill the process group: negative pgid.
        let pgid = child.id() as i32;
        unsafe {
            let _ = libc::kill(-pgid, libc::SIGKILL);
        }
        let _ = child.kill();
    }
    #[cfg(windows)]
    {
        let _ = child.kill();
        // Best-effort tree kill; ignore failure.
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        let _ = child.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_mgr() -> ShellJobManager {
        let dir = std::env::temp_dir().join(format!("acowork-shelljobs-{}", system_time_ms()));
        let _ = std::fs::create_dir_all(&dir);
        ShellJobManager::new(dir)
    }

    #[tokio::test]
    async fn soft_yield_then_await_exit() {
        let mgr = test_mgr();
        let (shell_path, shell_arg, command) = test_shell_sleep(2);
        let outcome = mgr
            .run_foreground(ShellSpawnRequest {
                session_id: "sess-test".into(),
                shell_path,
                shell_arg,
                command,
                work_dir: std::env::temp_dir().display().to_string(),
                tool_name: "shell".into(),
                block_until: Duration::from_millis(200),
                hard_kill: Duration::from_secs(30),
            })
            .await
            .expect("spawn");

        let job_id = match outcome {
            ShellRunOutcome::Yielded { job_id, .. } => job_id,
            other => panic!("expected yield, got {other:?}"),
        };

        let result = mgr
            .await_job(Some(&job_id), Duration::from_secs(10), None)
            .await;
        match result {
            AwaitResult::Exited {
                exit_code: Some(0), ..
            } => {}
            other => panic!("expected clean exit, got {other:?}"),
        }

        // Consumed ⇒ no pending completion; await path discards the log.
        assert!(mgr.take_completions("sess-test").is_empty());
        let log = mgr
            .jobs_root()
            .join(sanitize_path_component("sess-test"))
            .join(format!("{job_id}.log"));
        assert!(
            !log.exists(),
            "await Exited must delete ephemeral log at {}",
            log.display()
        );
    }

    #[tokio::test]
    async fn equal_block_and_hard_kill_prefers_soft_yield() {
        let mgr = test_mgr();
        let session = "sess-eq-bound";
        let (shell_path, shell_arg, command) = test_shell_sleep(30);
        let outcome = mgr
            .run_foreground(ShellSpawnRequest {
                session_id: session.into(),
                shell_path,
                shell_arg,
                command,
                work_dir: std::env::temp_dir().display().to_string(),
                tool_name: "shell".into(),
                block_until: Duration::from_millis(200),
                hard_kill: Duration::from_millis(200),
            })
            .await
            .expect("spawn");
        match outcome {
            ShellRunOutcome::Yielded { .. } => {}
            other => panic!("equal boundary must soft-yield, got {other:?}"),
        }
        mgr.cancel_session(session);
    }

    #[tokio::test]
    async fn soft_yield_then_hard_kill_await_reports_reason() {
        let mgr = test_mgr();
        let (shell_path, shell_arg, command) = test_shell_sleep(30);
        let outcome = mgr
            .run_foreground(ShellSpawnRequest {
                session_id: "sess-hk".into(),
                shell_path,
                shell_arg,
                command,
                work_dir: std::env::temp_dir().display().to_string(),
                tool_name: "shell".into(),
                block_until: Duration::from_millis(100),
                hard_kill: Duration::from_millis(400),
            })
            .await
            .expect("spawn");

        let job_id = match outcome {
            ShellRunOutcome::Yielded { job_id, .. } => job_id,
            other => panic!("expected yield, got {other:?}"),
        };

        let result = mgr
            .await_job(Some(&job_id), Duration::from_secs(5), None)
            .await;
        match result {
            AwaitResult::Exited {
                reason: JobEndReason::HardKill,
                ..
            } => {}
            other => panic!("expected hard_kill, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn echo_completes_in_foreground() {
        let mgr = test_mgr();
        let (shell_path, shell_arg, command) = test_shell_echo("hi-adr126");
        let outcome = mgr
            .run_foreground(ShellSpawnRequest {
                session_id: "sess-echo".into(),
                shell_path,
                shell_arg,
                command,
                work_dir: std::env::temp_dir().display().to_string(),
                tool_name: "shell".into(),
                block_until: Duration::from_secs(30),
                hard_kill: Duration::from_secs(60),
            })
            .await
            .expect("spawn");
        let job_id = match outcome {
            ShellRunOutcome::Completed { job_id, content, .. } => {
                assert!(content.contains("hi-adr126"), "{content}");
                job_id
            }
            other => panic!("expected completed, got {other:?}"),
        };
        // D8 falsifiability #7: foreground delivery must not enqueue a notice.
        assert!(mgr.take_completions("sess-echo").is_empty());
        assert!(!mgr.has_job(&job_id), "foreground completed job must be reaped");
    }

    #[test]
    fn output_watermark_caps_file_and_body() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-watermark-{}",
            system_time_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.log");
        let mut file = File::create(&path).unwrap();
        let mut body = Vec::new();
        let file_bytes = AtomicU64::new(0);
        let truncated = AtomicBool::new(false);
        let max = 16u64;

        append_capped_chunk(
            b"0123456789ABCDEFGHIJ", // 20 bytes
            Some(&mut file),
            &mut body,
            &file_bytes,
            &truncated,
            max,
        );
        assert!(truncated.load(Ordering::Relaxed));
        assert_eq!(file_bytes.load(Ordering::Relaxed), max);
        assert_eq!(body.len() as u64, max);

        // Further chunks are dropped entirely.
        append_capped_chunk(
            b"MORE",
            Some(&mut file),
            &mut body,
            &file_bytes,
            &truncated,
            max,
        );
        assert_eq!(file_bytes.load(Ordering::Relaxed), max);
        assert_eq!(body.len() as u64, max);
        drop(file);
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(on_disk.len() as u64, max);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn sync_complete_creates_no_log_file() {
        let mgr = test_mgr();
        let (shell_path, shell_arg, command) = test_shell_echo("no-log-please");
        let outcome = mgr
            .run_foreground(ShellSpawnRequest {
                session_id: "sess-nolog".into(),
                shell_path,
                shell_arg,
                command,
                work_dir: std::env::temp_dir().display().to_string(),
                tool_name: "shell".into(),
                block_until: Duration::from_secs(30),
                hard_kill: Duration::from_secs(60),
            })
            .await
            .expect("spawn");
        let job_id = match outcome {
            ShellRunOutcome::Completed { job_id, content, .. } => {
                assert!(content.contains("no-log-please"), "{content}");
                job_id
            }
            other => panic!("expected completed, got {other:?}"),
        };
        let path = mgr
            .jobs_root()
            .join(sanitize_path_component("sess-nolog"))
            .join(format!("{job_id}.log"));
        assert!(
            !path.exists(),
            "sync completion must not create durable log at {}",
            path.display()
        );
    }

    #[tokio::test]
    async fn soft_yield_materializes_log_file() {
        let mgr = test_mgr();
        let (shell_path, shell_arg, command) = test_shell_sleep(5);
        let outcome = mgr
            .run_foreground(ShellSpawnRequest {
                session_id: "sess-log".into(),
                shell_path,
                shell_arg,
                command,
                work_dir: std::env::temp_dir().display().to_string(),
                tool_name: "shell".into(),
                block_until: Duration::from_millis(100),
                hard_kill: Duration::from_secs(30),
            })
            .await
            .expect("spawn");
        let path = match outcome {
            ShellRunOutcome::Yielded { output_path, .. } => output_path,
            other => panic!("expected yield, got {other:?}"),
        };
        assert!(
            path.exists(),
            "sync→async yield must materialize log at {}",
            path.display()
        );
        // Stop the background job so the test does not leak a long sleep.
        if let Some(name) = path.file_stem().and_then(|s| s.to_str()) {
            mgr.cancel_job(name);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn take_completions_deletes_ephemeral_log() {
        let mgr = test_mgr();
        let session = "sess-del-notice";
        let (shell_path, shell_arg, command) = test_shell_sleep(2);
        let outcome = mgr
            .run_foreground(ShellSpawnRequest {
                session_id: session.into(),
                shell_path,
                shell_arg,
                command,
                work_dir: std::env::temp_dir().display().to_string(),
                tool_name: "shell".into(),
                block_until: Duration::from_millis(100),
                hard_kill: Duration::from_secs(30),
            })
            .await
            .expect("spawn");
        let (job_id, path) = match outcome {
            ShellRunOutcome::Yielded {
                job_id,
                output_path,
                ..
            } => (job_id, output_path),
            other => panic!("expected yield, got {other:?}"),
        };
        assert!(path.exists(), "log must exist mid-flight");

        // Wait until the background job exits and queues a completion notice.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !mgr.has_pending_completions(session) {
            if std::time::Instant::now() > deadline {
                panic!("timed out waiting for completion notice");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(path.exists(), "log must still exist until notice is taken");

        let notices = mgr.take_completions(session);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].job_id, job_id);
        assert!(
            path.exists(),
            "log must survive take_completions until discard after persist"
        );
        ShellJobManager::discard_completion_logs(&notices);
        assert!(
            !path.exists(),
            "discard_completion_logs must delete ephemeral log at {}",
            path.display()
        );
        let text = ShellJobManager::format_completion_system_text(&notices[0]);
        assert!(
            text.contains("do NOT file_read"),
            "completion text must forbid post-notice file_read: {text}"
        );
        assert!(
            text.contains("head 4KB + tail 1KB"),
            "completion text must advertise head+tail parity with sync: {text}"
        );
        assert!(
            !text.contains(&format!("output_path={}", path.display())),
            "completion text must not advertise output_path for reading"
        );
    }

    #[tokio::test]
    async fn completion_summary_preserves_head_and_tail() {
        // Async notice must match sync shell budget: large bodies keep a
        // head sentinel and a tail error sentinel (not head-only truncate).
        let mgr = test_mgr();
        let session = "sess-summary-ht";
        // ~8 KB of filler between markers so truncate_head_tail must fire.
        let (shell_path, shell_arg, command) = if cfg!(windows) {
            (
                "cmd".into(),
                "/C".into(),
                "echo HEAD_SENTINEL& for /L %i in (1,1,400) do @echo pad-line-%i& echo TAIL_ERR_SENTINEL"
                    .into(),
            )
        } else {
            (
                "/bin/sh".into(),
                "-c".into(),
                "echo HEAD_SENTINEL; i=0; while [ $i -lt 400 ]; do echo pad-line-$i; i=$((i+1)); done; echo TAIL_ERR_SENTINEL"
                    .into(),
            )
        };
        let outcome = mgr
            .run_foreground(ShellSpawnRequest {
                session_id: session.into(),
                shell_path,
                shell_arg,
                command,
                work_dir: std::env::temp_dir().display().to_string(),
                tool_name: "shell".into(),
                block_until: Duration::from_millis(0),
                hard_kill: Duration::from_secs(30),
            })
            .await
            .expect("spawn");
        let job_id = match outcome {
            ShellRunOutcome::Yielded { job_id, .. } => job_id,
            other => panic!("expected yield, got {other:?}"),
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !mgr.has_pending_completions(session) {
            if std::time::Instant::now() > deadline {
                panic!("timed out waiting for completion notice");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let notices = mgr.take_completions(session);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].job_id, job_id);
        let summary = &notices[0].summary;
        assert!(
            summary.contains("HEAD_SENTINEL"),
            "summary must keep head: {summary}"
        );
        assert!(
            summary.contains("TAIL_ERR_SENTINEL"),
            "summary must keep tail error (not head-only truncate): {summary}"
        );
        ShellJobManager::discard_completion_logs(&notices);
    }

    #[tokio::test]
    async fn cancel_session_wipes_shell_jobs_dir() {
        let mgr = test_mgr();
        let session = "sess-wipe-dir";
        let (shell_path, shell_arg, command) = test_shell_sleep(30);
        let outcome = mgr
            .run_foreground(ShellSpawnRequest {
                session_id: session.into(),
                shell_path,
                shell_arg,
                command,
                work_dir: std::env::temp_dir().display().to_string(),
                tool_name: "shell".into(),
                block_until: Duration::from_millis(100),
                hard_kill: Duration::from_secs(30),
            })
            .await
            .expect("spawn");
        let path = match outcome {
            ShellRunOutcome::Yielded { output_path, .. } => output_path,
            other => panic!("expected yield, got {other:?}"),
        };
        let session_dir = path.parent().expect("session dir").to_path_buf();
        assert!(path.exists(), "log must exist before teardown");
        assert!(session_dir.exists(), "session dir must exist before teardown");

        mgr.cancel_session(session);
        assert!(
            !session_dir.exists(),
            "cancel_session must wipe {}",
            session_dir.display()
        );
        assert!(!path.exists(), "log file must be gone with the session dir");
        assert!(mgr.take_completions(session).is_empty());
    }

    #[test]
    fn redirect_heuristic() {
        assert!(looks_like_stdout_redirect("echo x > /tmp/a"));
        assert!(!looks_like_stdout_redirect("echo x 2>&1 | grep y"));
    }

    /// Prefer `cmd` / `sh` for fast tests — PowerShell cold-start can exceed
    /// short block_until windows on Windows CI agents.
    fn test_shell_sleep(secs: u64) -> (String, String, String) {
        if cfg!(windows) {
            (
                "cmd".into(),
                "/C".into(),
                format!("ping -n {} 127.0.0.1 >NUL", secs + 1),
            )
        } else {
            ("/bin/sh".into(), "-c".into(), format!("sleep {secs}"))
        }
    }

    fn test_shell_echo(msg: &str) -> (String, String, String) {
        if cfg!(windows) {
            ("cmd".into(), "/C".into(), format!("echo {msg}"))
        } else {
            ("/bin/sh".into(), "-c".into(), format!("echo {msg}"))
        }
    }
}
