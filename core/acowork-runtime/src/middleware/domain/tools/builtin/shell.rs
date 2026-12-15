//! Shell command execution tool
//!
//! Platform-aware shell registration: on Windows, Git Bash and PowerShell are
//! registered as separate tools so the LLM can prefer bash and fall back to
//! PowerShell. On Linux/macOS, a single "shell" tool uses the system shell.
//!
//! Runtime safety: each invocation checks whether the shell binary still exists
//! (e.g. user uninstalled Git) and returns an LLM-actionable error pointing to
//! the fallback tool instead of a cryptic "command not found".

use acowork_core::tools::traits::{Tool, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;
use std::path::Path;

use crate::middleware::domain::tools::output;

/// A concrete shell executor registered as a tool.
///
/// Different instances represent different shells (bash, powershell, etc.)
/// so the LLM sees distinct tools with distinct descriptions and can make
/// informed choices about which to use.
pub struct ShellTool {
    /// Tool name exposed to LLM (e.g. "bash", "powershell", "shell")
    tool_name: String,
    /// Human-readable shell identifier for error messages
    shell_name: String,
    /// Shell binary to invoke (e.g. "bash", "pwsh", "/bin/zsh")
    shell_binary: String,
    /// Full path resolved at registration time (used for existence check)
    shell_path: String,
    /// CLI flag for passing a command string (e.g. "-c", "-Command")
    shell_arg: String,
    /// ADR-126: shared soft-yield / background job registry.
    jobs: std::sync::Arc<crate::middleware::domain::tools::shell_jobs::ShellJobManager>,
}

impl ShellTool {
    /// Create a shell tool with explicit binary path.
    ///
    /// `shell_path` is the fully-resolved path used for existence checks.
    /// `shell_binary` is what's passed to `std::process::Command::new()`.
    pub fn new(
        tool_name: &str,
        shell_name: &str,
        shell_binary: &str,
        shell_path: &str,
        shell_arg: &str,
        jobs: std::sync::Arc<crate::middleware::domain::tools::shell_jobs::ShellJobManager>,
    ) -> Self {
        Self {
            tool_name: tool_name.to_string(),
            shell_name: shell_name.to_string(),
            shell_binary: shell_binary.to_string(),
            shell_path: shell_path.to_string(),
            shell_arg: shell_arg.to_string(),
            jobs,
        }
    }

    /// Build the ToolSpec with a platform-appropriate description.
    ///
    /// Bash tools get Unix-style guidance; PowerShell tools get Windows-style
    /// guidance so the LLM produces syntactically correct commands. All three
    /// branches share the head+tail budget hint so the LLM sees the same
    /// output contract regardless of platform — this is the *only* signal
    /// it has about the 4 KB + 1 KB truncation behaviour.
    fn build_spec(&self) -> ToolSpec {
        // Shared budget hint: must mention "4 KB" + "1 KB" (test guard) and
        // both "grep" (for Unix/zsh/bash) and "Select-String" (for
        // PowerShell) so the test assertion holds on every platform.
        const HEAD_TAIL_HINT: &str = "IMPORTANT: Output shows the first 4 KB \
            and the last 1 KB — anything in between is replaced with an \
            '[... N bytes omitted from middle]' marker. For diagnostic commands \
            (compile errors, test failures, stack traces) the actionable error \
            is almost always at the tail and is preserved. To avoid the marker \
            entirely, pre-filter with 'grep', 'head', 'tail', or narrower \
            command flags. To re-query the omitted middle, use 'grep -n' on \
            Unix-like shells or 'Select-String' on PowerShell.";
        // ADR-126: soft-yield contract (Cursor-style policy in the description).
        const SOFT_YIELD_HINT: &str = "\
Sync vs async (ADR-126) — read carefully: \
DEFAULT: omit block_until_ms or use 30000. Most commands MUST use this sync \
default. Do NOT set block_until_ms: 0 by habit. \
(1) SYNC (default 30000): toolcall blocks. Finishes inside the window → NO \
runtime log — read this tool result only (head 4KB + tail 1KB). No output_path. \
(2) SYNC→ASYNC: window expires while still running without error → soft-yield; \
runtime THEN creates an ephemeral mid-flight log at output_path and keeps the \
process. Prefer this over jumping to 0 when unsure of runtime. \
(3) ASYNC only when you KNOW it is long-running (multi-minute builds, packaging, \
deploys, servers/watchers): block_until_ms: 0 — log created immediately. \
Wrong: short git/npm/ls/echo with 0. Right: default 30s; let soft-yield happen \
if it overruns. \
For (2)/(3): end the turn; the completion notice IS the async tool result \
(head 4KB + tail 1KB, same as sync). file_read(output_path) only mid-flight if \
the user urges a status check — NEVER after the notice (log is discarded). \
Do NOT wait on a previous soft-yielded / background shell job by running a \
delay command — e.g. `sleep N`, `timeout N …`, or `ping` loops. `sleep` is fine \
as real work; it MUST NOT substitute for the completion notice. Do NOT wrap \
the job itself in `timeout N`. Do NOT redirect stdout solely to persist \
output. Command-written workspace logs are unrelated.";
        // Pipelines without pipefail report the last stage's status — `| tail`
        // then yields exit_code=0 even when cargo/clippy failed. Teach bash
        // explicitly; PowerShell does not use POSIX pipefail.
        const PIPEFAIL_HINT: &str = "Exit codes: if you pipe (`| head`/`| tail`/`| grep`), \
            start with `set -o pipefail` (or check `${PIPESTATUS[0]}`) so a \
            failing left-hand command is not masked as exit_code=0. Prefer \
            narrower flags over `| tail` when you need a trustworthy status.";
        let description = match self.tool_name.as_str() {
            "bash" => format!(
                "Execute a command in Git Bash (Unix-style shell on Windows). \
                 {HEAD_TAIL_HINT} {SOFT_YIELD_HINT} {PIPEFAIL_HINT} \
                 For absolute paths outside the workspace, prefer Windows format (e.g. 'C:/Users/...'). \
                 {fallback}",
                fallback = self.fallback_hint()
            ),
            "powershell" => format!(
                "Execute a command in {shell_name} ({shell_binary}). \
                 {HEAD_TAIL_HINT} {SOFT_YIELD_HINT} \
                 Use this if 'bash' is unavailable or for Windows-specific tasks. \
                 Prefer Select-Object -First/-Last over piping solely to shrink \
                 output when you need the process exit code. \
                 {fallback}",
                shell_name = self.shell_name,
                shell_binary = self.shell_binary,
                fallback = self.fallback_hint()
            ),
            _ => format!(
                "Execute a command in {shell_name} ({shell_binary}). \
                 {HEAD_TAIL_HINT} {SOFT_YIELD_HINT} \
                 Use with caution.",
                shell_name = self.shell_name,
                shell_binary = self.shell_binary
            ),
        };

        ToolSpec {
            name: self.tool_name.clone(),
            description,
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "The shell command to execute"
                    },
                    "block_until_ms": {
                        "type": "number",
                        "description": "Sync wait window (ms). DEFAULT 30000 — use this for almost all \
                            commands. Finish in window → inline result, no log. Window expires while \
                            running → soft-yield + ephemeral mid-flight log. Set 0 ONLY when certain \
                            the command is long-running (builds/packaging/servers); do not default \
                            to 0. Not a hard kill."
                    }
                },
                "required": ["command"]
            }),
        }
    }

    /// Hint about fallback tools when this shell is unavailable at runtime.
    fn fallback_hint(&self) -> String {
        match self.tool_name.as_str() {
            "bash" => "If this tool returns an error about 'bash' not found, \
                       use the 'powershell' tool instead — Git Bash may have \
                       been uninstalled or moved."
                .to_string(),
            "powershell" => "If this tool returns an error about 'powershell' not found, \
                             try the 'bash' tool if available."
                .to_string(),
            _ => String::new(),
        }
    }

    /// Check whether the shell binary still exists on disk.
    ///
    /// Covers the case where Git (bash.exe) or PowerShell was uninstalled
    /// after the agent process started.
    fn binary_exists(&self) -> bool {
        // Fast path: check the resolved path from registration time
        if Path::new(&self.shell_path).exists() {
            return true;
        }
        // Slow path: try executing a trivial command using the shell's own
        // argument convention. This is the same approach used by detect_shell()
        // and is more reliable than `where`/`which` on Windows where PowerShell
        // may be registered differently.
        let test_cmd = if cfg!(windows) { "echo ok" } else { "true" };
        std::process::Command::new(&self.shell_binary)
            .arg(&self.shell_arg)
            .arg(test_cmd)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// ADR-117 D4 layer 3: misuse mitigation for writes into the platform data
/// directory, NOT a security boundary. Plain string matching cannot stop
/// variable interpolation, a `cd` followed by a relative path, or an
/// interpreter one-liner (`python -c ...`). The threat model is an agent
/// accidentally writing `~/.acowork/...`, not a malicious attacker; the end
/// state is OS-level sandboxing (Windows Job Object / AppContainer, Linux
/// namespaces), which is out of scope here.
///
/// All three shell tool names (`bash`, `powershell`, `shell`) funnel through
/// this one `ShellTool::execute`, so a single check covers every platform.
///
/// Only *write-intent* commands are blocked. Rejecting every mention of the
/// prefix also killed legitimate diagnostics (`grep -r "~/.acowork"`,
/// `ls ~/.acowork/acowork-pm`), which pushed agents towards workarounds and
/// made the guard useless. Like the prefix match itself, write-intent is a
/// heuristic — it is explicitly not a security boundary.
fn protected_prefix_hit(command: &str) -> Option<String> {
    let normalized = command.replace('\\', "/").to_ascii_lowercase();
    if !looks_like_write(&normalized) {
        return None;
    }
    let mut needles = vec![
        "~/.acowork".to_string(),
        "$home/.acowork".to_string(),
        "${home}/.acowork".to_string(),
        "$userprofile/.acowork".to_string(),
        "${userprofile}/.acowork".to_string(),
        "%userprofile%/.acowork".to_string(),
        "$acowork_pm_home".to_string(),
        "${acowork_pm_home}".to_string(),
        "%acowork_pm_home%".to_string(),
        "$acowork_pm_data_dir".to_string(),
        "${acowork_pm_data_dir}".to_string(),
        "%acowork_pm_data_dir%".to_string(),
    ];
    if let Some(dir) = acowork_core::workspace::platform_data_dir() {
        needles.push(
            dir.to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase(),
        );
    }
    // PM's data directory can be relocated by config. Guard that resolved
    // path too — otherwise `ACOWORK_PM_HOME` installs have no protection at
    // all. Very short / non-path values are skipped so an env var like `.`
    // cannot turn the guard into a blanket shell block.
    for key in ["ACOWORK_PM_HOME", "ACOWORK_PM_DATA_DIR"] {
        if let Some(value) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            let needle = value
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase();
            if needle.len() >= 8 && needle.contains('/') {
                needles.push(needle);
            }
        }
    }
    needles
        .into_iter()
        .find(|needle| normalized.contains(needle.as_str()))
}

/// Coarse shell write-intent detection (lowercase, `/`-normalized input).
///
/// Intentionally over-inclusive for mutation verbs: a false rejection costs
/// one tool call, while a false negative is the data-corruption incident this
/// guard exists to prevent. Read-only inspection verbs (`cat`, `grep`, `ls`,
/// `find`, `stat`, `head`, `tail`, `Select-String`, `Get-Content`) are not in
/// the list.
fn looks_like_write(command: &str) -> bool {
    const WRITE_TOKENS: &[&str] = &[
        ">>",
        ">",
        "tee ",
        "tee\t",
        "rm ",
        "rm\t",
        "rm -",
        "mv ",
        "cp ",
        "cp -",
        "mkdir",
        "touch ",
        "sed -i",
        "perl -pi",
        "dd ",
        "truncate ",
        "install ",
        "chmod ",
        "chown ",
        "ln -",
        "unlink ",
        "del ",
        "erase ",
        "copy ",
        "move ",
        "rename ",
        "sqlite3 ",
        "set-content",
        "add-content",
        "out-file",
        "new-item",
        "remove-item",
        "move-item",
        "copy-item",
        "rename-item",
        "set-item",
        "clear-content",
    ];
    // `>` alone also matches `->` in prose, but a command mentioning the
    // platform data dir alongside `>` is already suspicious enough.
    WRITE_TOKENS.iter().any(|token| command.contains(token))
}

#[async_trait]
impl Tool for ShellTool {
    fn spec(&self) -> ToolSpec {
        self.build_spec()
    }

    async fn execute(
        &self,
        params: Value,
        work_dir: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        let ctx = acowork_core::tools::traits::ToolContext {
            work_dir: work_dir.map(|s| s.to_string()),
            ..Default::default()
        };
        self.execute_with_context(params, &ctx).await
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &acowork_core::tools::traits::ToolContext,
    ) -> acowork_core::error::Result<ToolResult> {
        let command = params["command"].as_str().unwrap_or("");

        if command.is_empty() {
            return Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some("Missing 'command' parameter".to_string()),
                token_usage: None,
            });
        }

        if let Some(hit) = protected_prefix_hit(command) {
            tracing::warn!(
                tool = %self.tool_name,
                matched = %hit,
                "shell: blocked access to the platform data directory"
            );
            return Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some(format!(
                    "Command rejected: it targets the platform data directory (`{hit}`). \
                     Files under ~/.acowork/ are owned by the platform services — use the \
                     corresponding app's API (PM: pm_* tools / REST, memory, doc) instead of \
                     writing to them directly. This command was NOT executed: {command}"
                )),
                token_usage: None,
            });
        }

        if !self.binary_exists() {
            let hint = self.fallback_hint();
            let error_msg = if hint.is_empty() {
                format!(
                    "Shell binary '{}' ({}) not found. \
                     This may happen if the shell was uninstalled or moved. \
                     This command was NOT executed: {}",
                    self.shell_name, self.shell_path, command
                )
            } else {
                format!(
                    "Shell binary '{}' ({}) not found. {} \
                     This command was NOT executed: {}",
                    self.shell_name, self.shell_path, hint, command
                )
            };
            tracing::warn!(
                tool = %self.tool_name,
                shell_binary = %self.shell_binary,
                shell_path = %self.shell_path,
                "shell: binary not found at runtime"
            );
            return Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some(error_msg),
                token_usage: None,
            });
        }

        let effective_work_dir = ctx.work_dir.as_deref().unwrap_or(".");
        let block_until_ms = params["block_until_ms"]
            .as_u64()
            .or_else(|| params["block_until_ms"].as_f64().map(|f| f as u64))
            .unwrap_or(crate::middleware::domain::tools::shell_jobs::DEFAULT_BLOCK_UNTIL_MS);
        // ADR-126 D3: hard-kill ceiling from Timeouts.tool_timeout_ms.
        // Sync window may equal the ceiling (clamped); run_foreground prefers
        // soft-yield on that boundary so the async path still fires (D2).
        let hard_kill_ms = ctx.tool_timeout_ms.unwrap_or(600_000).max(1);
        let block_until =
            std::time::Duration::from_millis(block_until_ms.min(hard_kill_ms));
        let hard_kill = std::time::Duration::from_millis(hard_kill_ms);
        let session_id = ctx
            .session_id
            .clone()
            .unwrap_or_else(|| "no-session".to_string());

        tracing::debug!(
            command = %command,
            shell = %self.shell_binary,
            work_dir = %effective_work_dir,
            block_until_ms,
            hard_kill_ms,
            "shell: executing command (ADR-126 soft-yield)"
        );

        let outcome = self
            .jobs
            .run_foreground(crate::middleware::domain::tools::shell_jobs::ShellSpawnRequest {
                session_id,
                shell_path: self.shell_path.clone(),
                shell_arg: self.shell_arg.clone(),
                command: command.to_string(),
                work_dir: effective_work_dir.to_string(),
                tool_name: self.tool_name.clone(),
                block_until,
                hard_kill,
            })
            .await;

        match outcome {
            Ok(crate::middleware::domain::tools::shell_jobs::ShellRunOutcome::Completed {
                job_id,
                pid,
                exit_code,
                content,
                pty,
                redirect_warning,
            }) => {
                let (content, _truncated) = output::truncate_head_tail_output(
                    &content,
                    output::MAX_SHELL_HEAD_BYTES,
                    output::MAX_SHELL_TAIL_BYTES,
                );
                let ok = exit_code == Some(0);
                // Sync finish: no durable runtime log — LLM must use this result.
                let mut content = format!(
                    "{content}\n\n[sync] job_id={job_id} pid={pid} pty={pty} \
                     (no runtime log file — output is only in this tool result)"
                );
                if redirect_warning {
                    content.push_str(
                        "\n[warning] command appears to redirect stdout; capture stream may be empty",
                    );
                }
                Ok(ToolResult {
                    content_parts: None,
                    ok,
                    content,
                    error: if ok {
                        None
                    } else {
                        Some(format!(
                            "Exit code: {}",
                            exit_code.unwrap_or(-1)
                        ))
                    },
                    token_usage: None,
                })
            }
            Ok(crate::middleware::domain::tools::shell_jobs::ShellRunOutcome::Yielded {
                job_id,
                output_path,
                pid,
                content,
                pty,
                redirect_warning,
            }) => {
                let (content, _truncated) = output::truncate_head_tail_output(
                    &content,
                    output::MAX_SHELL_HEAD_BYTES,
                    output::MAX_SHELL_TAIL_BYTES,
                );
                let mut body = format!(
                    "Command still running — moved to background (async).\n\
                     An ephemeral mid-flight log exists while the job runs:\n\
                     job_id={job_id}\npid={pid}\noutput_path={}\npty={pty}\n\
                     End this turn now. The completion notice IS the result \
                     (log is discarded after that notice). Do NOT poll this job \
                     with `sleep` / `timeout` / ping-loops — that is not how you \
                     wait for it; `sleep` remains fine when it is the actual \
                     work. file_read(output_path) only mid-flight if the user \
                     urges a status check.\n\n\
                     --- output so far ---\n{content}",
                    output_path.display()
                );
                if redirect_warning {
                    body.push_str(
                        "\n[warning] command appears to redirect stdout; capture stream may be empty",
                    );
                }
                Ok(ToolResult {
                    content_parts: None,
                    ok: true, // yield is not failure
                    content: body,
                    error: None,
                    token_usage: None,
                })
            }
            Err(e) => {
                tracing::warn!(
                    command = %command,
                    error = %e,
                    "shell: failed to execute command"
                );
                Ok(ToolResult {
                    content_parts: None,
                    ok: false,
                    content: String::new(),
                    error: Some(format!("Failed to execute command: {e}")),
                    token_usage: None,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_jobs() -> std::sync::Arc<crate::middleware::domain::tools::shell_jobs::ShellJobManager> {
        std::sync::Arc::new(crate::middleware::domain::tools::shell_jobs::ShellJobManager::new(
            std::env::temp_dir(),
        ))
    }

    fn make_tool(name: &str, binary: &str) -> ShellTool {
        ShellTool::new(name, name, binary, binary, "-c", test_jobs())
    }

    #[test]
    fn protected_prefix_guard_rejects_platform_data_writes() {
        for cmd in [
            "echo x >> ~/.acowork/acowork-pm/projects/p-1/tasks/t-1/task.json",
            "echo x >> $HOME/.acowork/acowork-pm/task.json",
            "echo x >> ${HOME}/.acowork/acowork-node/x",
            r"echo x >> %USERPROFILE%\.acowork\acowork-user\x.json",
            "echo x >> $USERPROFILE/.acowork/x",
        ] {
            assert!(protected_prefix_hit(cmd).is_some(), "should reject: {cmd}");
        }
    }

    #[test]
    fn protected_prefix_guard_allows_unrelated_commands() {
        for cmd in [
            "echo hello",
            "ls -la ./workspace",
            "cat ./src/.acowork-notes.txt",
            "python -c 'print(1)'",
        ] {
            assert!(protected_prefix_hit(cmd).is_none(), "should allow: {cmd}");
        }
    }

    /// Read-only inspection of the platform data dir is legitimate. A guard
    /// that rejects every mention of the prefix pushed agents towards
    /// workarounds and made diagnostics impossible.
    #[test]
    fn protected_prefix_guard_allows_read_only_inspection() {
        for cmd in [
            "ls -la ~/.acowork/acowork-pm/projects",
            "cat ~/.acowork/acowork-pm/projects/p-1/project.json",
            "grep -r \"~/.acowork\" ./docs",
            "find $HOME/.acowork -name 'task.json' -maxdepth 6",
            "Get-Content $HOME/.acowork/acowork-pm/acowork-pm.toml",
            "Select-String -Path ./src/* -Pattern '%USERPROFILE%/.acowork'",
        ] {
            assert!(
                protected_prefix_hit(cmd).is_none(),
                "read-only command should be allowed: {cmd}"
            );
        }
    }

    /// A relocated PM data dir must be protected too; otherwise
    /// `ACOWORK_PM_HOME` / `ACOWORK_PM_DATA_DIR` installs get no guard at all.
    #[test]
    fn protected_prefix_guard_covers_a_custom_pm_data_dir() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap();
        let custom = "/var/lib/acowork-custom-pm-home-xyz";
        // SAFETY: edition 2024; serialized by ENV_LOCK, and no other test in
        // this binary reads these two variables.
        unsafe {
            std::env::set_var("ACOWORK_PM_DATA_DIR", custom);
        }
        let cmd = format!("echo x >> {custom}/projects/p-1/tasks/t-1/task.json");
        assert!(
            protected_prefix_hit(&cmd).is_some(),
            "custom PM data dir must be protected: {cmd}"
        );
        unsafe {
            std::env::remove_var("ACOWORK_PM_DATA_DIR");
        }
    }

    #[test]
    fn protected_prefix_guard_matches_expanded_home_when_available() {
        if let Some(dir) = acowork_core::workspace::platform_data_dir() {
            let cmd = format!("echo x >> {}/acowork-pm/task.json", dir.display());
            assert!(protected_prefix_hit(&cmd).is_some(), "should reject: {cmd}");
        }
    }

    #[tokio::test]
    async fn protected_prefix_guard_runs_before_the_binary_check() {
        // A non-existent binary proves the guard rejects before any spawn.
        let tool = ShellTool::new(
            "powershell",
            "PowerShell",
            "definitely_does_not_exist_shell_xyz",
            "/definitely/not/a/real/path/pwsh.exe",
            "-Command",
            test_jobs(),
        );
        let result = tool
            .execute(
                serde_json::json!({"command": "echo x >> ~/.acowork/acowork-pm/task.json"}),
                None,
            )
            .await
            .unwrap();
        assert!(!result.ok);
        let err = result.error.unwrap();
        assert!(err.contains("platform data directory"));
        assert!(
            !err.contains("not found"),
            "guard must run before binary_exists"
        );
    }

    #[tokio::test]
    async fn test_missing_command_parameter() {
        let tool = make_tool("bash", "bash");
        let result = tool.execute(serde_json::json!({}), None).await.unwrap();
        assert!(!result.ok);
        assert!(result.error.unwrap().contains("Missing 'command'"));
    }

    #[tokio::test]
    async fn test_empty_command_parameter() {
        let tool = make_tool("bash", "bash");
        let result = tool
            .execute(serde_json::json!({"command": ""}), None)
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(result.error.unwrap().contains("Missing 'command'"));
    }

    #[tokio::test]
    async fn test_runtime_binary_missing_error_includes_hint() {
        // Use a binary name that definitely does not exist
        let tool = ShellTool::new(
            "bash",
            "Git Bash",
            "definitely_does_not_exist_shell_xyz",
            "/definitely/not/a/real/path/bash.exe",
            "-c",
            test_jobs(),
        );
        let result = tool
            .execute(serde_json::json!({"command": "echo hello"}), None)
            .await
            .unwrap();
        assert!(!result.ok);
        let err = result.error.unwrap();
        assert!(
            err.contains("not found"),
            "Error should mention binary not found: {}",
            err
        );
        assert!(
            err.contains("powershell"),
            "Error should hint at fallback tool: {}",
            err
        );
        assert!(
            err.contains("NOT executed"),
            "Error should state command was not executed: {}",
            err
        );
    }

    #[tokio::test]
    async fn test_valid_command_executes() {
        // Use detected_shells() which provides the fully-resolved path
        let shells = crate::middleware::domain::dispatch::platform::detected_shells();
        let primary = shells
            .first()
            .expect("Should have at least one available shell");

        let tool = ShellTool::new(
            &primary.tool_name,
            &primary.display_name,
            &primary.binary,
            &primary.path,
            &primary.arg,
            test_jobs(),
        );
        let result = tool
            .execute(
                serde_json::json!({"command": "echo hello_agentcowork"}),
                Some("."),
            )
            .await
            .unwrap();
        assert!(result.ok, "echo should succeed: {:?}", result.error);
        assert!(
            result.content.contains("hello_agentcowork"),
            "Output should contain echo text: {}",
            result.content
        );
    }

    // ── E2E: output truncation behaviour ─────────────────────────────
    //
    // These tests go through `Tool::execute()` (the actual LLM-facing
    // entry point) and verify the head+tail truncation behaviour at the
    // 4 KB + 1 KB budget. They are critical because the previous
    // constant-driven design (`truncate_output` with a single byte cap
    // would throw away stderr at the tail — see git history of
    // `tools/output.rs::truncate_head_tail_output`).

    /// Build a real `ShellTool` from the platform-detected shell. Panics
    /// with a clear message if no shell is available (which is itself a
    /// CI-environment bug worth surfacing).
    fn real_shell() -> ShellTool {
        let shells = crate::middleware::domain::dispatch::platform::detected_shells();
        let primary = shells
            .first()
            .expect("E2E shell test requires at least one shell on PATH");
        ShellTool::new(
            &primary.tool_name,
            &primary.display_name,
            &primary.binary,
            &primary.path,
            &primary.arg,
            test_jobs(),
        )
    }

    /// Generate N bytes of 'x' on stdout. Cross-platform (bash + sh).
    fn cmd_stdout_n_bytes(n: usize) -> String {
        format!("head -c {n} /dev/zero | tr '\\0' 'x'")
    }

    /// Generate N bytes of 'x' on stderr.
    fn cmd_stderr_n_bytes(n: usize) -> String {
        format!("head -c {n} /dev/zero | tr '\\0' 'x' >&2")
    }

    #[tokio::test]
    async fn e2e_small_output_returns_full_content_no_marker() {
        let tool = real_shell();
        let result = tool
            .execute(serde_json::json!({"command": "echo hello"}), None)
            .await
            .unwrap();
        assert!(result.ok);
        assert!(result.content.contains("hello"));
        assert!(
            !result.content.contains("omitted from middle"),
            "small output must not trigger marker: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn e2e_large_stdout_truncated_with_head_tail_marker() {
        // 50 KB stdout ≫ 5 KB budget → must be truncated.
        let tool = real_shell();
        let n = 50_000;
        let result = tool
            .execute(serde_json::json!({"command": cmd_stdout_n_bytes(n)}), None)
            .await
            .unwrap();
        assert!(result.ok);

        let content_len = result.content.len();
        // After truncation: budget (5 KB) + marker (~250 bytes). Anything
        // noticeably under n proves truncation happened.
        assert!(
            content_len < n / 4,
            "expected truncation; got {content_len} bytes (orig {n})"
        );
        // Head + tail were both kept
        assert!(
            result.content.contains("omitted from middle"),
            "marker must be present: {}",
            &result.content[..result.content.len().min(500)]
        );
        // Marker carries the omitted byte count
        assert!(
            result.content.contains("bytes omitted"),
            "marker must show byte count"
        );
        // Marker offers re-query commands (this is the whole point of head+tail over naive head)
        assert!(
            result.content.contains("grep -n"),
            "marker must teach LLM how to fetch the missing middle"
        );
    }

    #[tokio::test]
    async fn e2e_large_stderr_only_preserves_stderr_at_tail() {
        // When stderr is the only signal (e.g. cargo/pytest failure
        // pattern), it must survive head+tail truncation. Critical
        // regression guard.
        let tool = real_shell();
        let n = 30_000;
        // Stderr has a unique sentinel at the very end so we can detect
        // whether the tail was preserved.
        let sentinel = "FATAL_ERROR_SENTINEL_AT_END";
        let cmd = format!("{{ {}; echo '{sentinel}' >&2; }}", cmd_stderr_n_bytes(n));
        let result = tool
            .execute(serde_json::json!({"command": cmd}), None)
            .await
            .unwrap();
        assert!(result.ok);
        assert!(
            result.content.contains(sentinel),
            "stderr tail sentinel must survive truncation (1 KB tail budget)"
        );
        // ADR-126: stdout/stderr are process-level tee'd into one body stream
        // (no separate "STDERR:" wrapper). The sentinel above is the contract.
    }

    #[tokio::test]
    async fn e2e_large_stdout_short_stderr_preserves_stderr_at_tail() {
        // THE central bug the head+tail design solves: a large stdout
        // used to crowd the short stderr off the end of a head-only
        // truncate. With head+tail, stderr sits at the very end (after
        // the "STDERR:" wrapper) and falls inside the 1 KB tail budget.
        let tool = real_shell();
        let sentinel = "PYTEST_FAIL_SENTINEL";
        let cmd = format!(
            "{{ {}; echo '{sentinel}' >&2; }}",
            cmd_stdout_n_bytes(50_000)
        );
        let result = tool
            .execute(serde_json::json!({"command": cmd}), None)
            .await
            .unwrap();
        assert!(result.ok);
        assert!(
            result.content.contains(sentinel),
            "stderr must be preserved in tail even when stdout is huge"
        );
    }

    #[tokio::test]
    async fn e2e_exact_budget_no_marker() {
        // Output exactly MAX_SHELL_HEAD_BYTES + MAX_SHELL_TAIL_BYTES
        // bytes → no marker (boundary case). Regression guard: the
        // off-by-one that would make this trigger a marker is easy to
        // introduce.
        let tool = real_shell();
        let n = output::MAX_SHELL_HEAD_BYTES + output::MAX_SHELL_TAIL_BYTES;
        let result = tool
            .execute(serde_json::json!({"command": cmd_stdout_n_bytes(n)}), None)
            .await
            .unwrap();
        assert!(result.ok);
        assert!(
            !result.content.contains("omitted from middle"),
            "exact-budget output must not trigger marker (n={n}, got {} bytes)",
            result.content.len()
        );
        // And the content should be roughly the full input (no marker bytes added)
        assert!(result.content.len() >= n);
    }

    #[tokio::test]
    async fn e2e_just_over_budget_triggers_marker() {
        let tool = real_shell();
        let n = output::MAX_SHELL_HEAD_BYTES + output::MAX_SHELL_TAIL_BYTES + 100;
        let result = tool
            .execute(serde_json::json!({"command": cmd_stdout_n_bytes(n)}), None)
            .await
            .unwrap();
        assert!(result.ok);
        assert!(
            result.content.contains("omitted from middle"),
            "output one byte over budget must trigger marker"
        );
        assert!(result.content.contains("100 bytes omitted"));
    }

    #[tokio::test]
    async fn e2e_spec_value_describes_head_tail_budget() {
        // The spec text is the LLM's only signal about output shape. If
        // this drifts from the actual behaviour, the LLM mispredicts.
        let tool = real_shell();
        let spec = tool.spec();
        let desc = &spec.description;

        // The bash description must mention both the head and tail
        // budget so the LLM knows what's preserved.
        assert!(
            desc.contains("4 KB") && desc.contains("1 KB"),
            "bash spec must mention both 4 KB and 1 KB budgets; got: {desc}"
        );
        // Must teach the LLM how to recover the omitted middle.
        assert!(
            desc.contains("grep") || desc.contains("Select-String"),
            "bash spec must offer a concrete re-query hint; got: {desc}"
        );
        // Should NOT lie about being a simple byte cap (that would be
        // the old behaviour and contradict the actual head+tail design).
        assert!(
            !desc.contains("capped at"),
            "bash spec must not claim a single 'capped at' byte cap; got: {desc}"
        );
    }

    #[tokio::test]
    async fn e2e_spec_value_schema_does_not_change_with_constant_drift() {
        // Regression guard: spec schema must stay stable so LLM tool
        // calls keep working when the constants change.
        let tool = real_shell();
        let schema = tool.spec().input_schema;
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["command"].is_object());
        let required = schema["required"].as_array().unwrap();
        assert_eq!(
            required,
            &vec![serde_json::Value::String("command".to_string())]
        );
    }
}
