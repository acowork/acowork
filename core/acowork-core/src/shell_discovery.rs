//! Locating the shells a machine actually has (ADR-130 M4).
//!
//! Two consumers, one implementation:
//!
//! - `acowork-runtime::platform::detected_shells()` registers the agent's
//!   **non-interactive** shell tools (`bash -c`, `powershell -Command`).
//!   Its order, `tool_name` set and `-c`/`-Command` flags are pinned by the
//!   runtime's own tests, so this module must describe the machine, not
//!   decide a policy on its behalf.
//! - `acowork-node`'s PTY engine needs an **interactive** shell for a human
//!   (ADR-130): no `-c`, a login/interactive flag where the shell has one.
//!
//! The split matters because the two want different *first choices*: the
//! agent's tool list prefers Git Bash on Windows (its scripts are POSIX),
//! while a human terminal prefers PowerShell 7 (the platform's own shell).
//! Before this module the detection logic existed once, inside the runtime,
//! and the node would have had to grow a second copy of it — two answers to
//! "which shell does this machine have", drifting independently.
//!
//! ## What "detected" means here
//!
//! Presence is decided by spawning, not by `cfg!`: this crate cannot know
//! which shells a *particular* machine has (a container may ship only `sh`,
//! a Windows box may have no Git Bash). Every probe is best-effort and a
//! failed probe simply omits the candidate.
//!
//! The result is **ordered deterministically**: the same machine always
//! yields the same sequence, because callers index into it (the runtime
//! marks the first entry primary) and because a shuffled order would churn
//! the agent's tool registration on every restart.

use std::path::PathBuf;

/// Which shell a candidate is — the discriminator callers match on instead
/// of comparing program strings (a Git Bash `bash` and a system `bash` are
/// different things on Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    /// Git for Windows' `bash.exe` (never WSL's stub — see
    /// [`is_wsl_bash`]).
    GitBash,
    /// PowerShell 7 (`pwsh`).
    Pwsh,
    /// Windows PowerShell 5.1 (`powershell`).
    WindowsPowerShell,
    /// `cmd.exe`.
    Cmd,
    /// Any Unix login shell: `$SHELL`, `bash` or `sh`.
    UnixShell,
}

/// One shell found on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCandidate {
    pub kind: ShellKind,
    /// The name to hand to `Command::new` / a PTY spawn (`bash`, `pwsh`,
    /// `cmd`, `zsh`, …).
    pub program: String,
    /// Best resolved absolute path when one was found; falls back to the
    /// bare program name so a PATH lookup at spawn time is still possible.
    pub path: PathBuf,
}

impl ShellCandidate {
    /// Human-readable name for logs, `NodeInfo` and the terminal's title.
    pub fn display_name(&self) -> String {
        match self.kind {
            ShellKind::GitBash => "Git Bash".to_string(),
            ShellKind::Pwsh => "PowerShell 7 (pwsh)".to_string(),
            ShellKind::WindowsPowerShell => "Windows PowerShell 5.1".to_string(),
            ShellKind::Cmd => "cmd.exe".to_string(),
            // On Unix the program *is* the name ("bash", "zsh", "sh").
            ShellKind::UnixShell => self.program.clone(),
        }
    }

    /// Arguments that start this shell **interactively** (ADR-130).
    ///
    /// Deliberately not the runtime's `-c` / `-Command`: those make the
    /// shell run one string and exit, which is the opposite of a terminal.
    /// A PTY is enough to make `bash`/`zsh`/`sh` interactive, so Unix
    /// needs no flags at all; the Windows wrappers need to be told not to
    /// print their banner or (for Git Bash) to run a login shell so
    /// `~/.bashrc` applies the way a user expects.
    pub fn interactive_args(&self) -> &'static [&'static str] {
        match self.kind {
            ShellKind::GitBash => &["--login", "-i"],
            ShellKind::Pwsh | ShellKind::WindowsPowerShell => &["-NoLogo"],
            ShellKind::Cmd => &[],
            ShellKind::UnixShell => &[],
        }
    }
}

/// Known Git-for-Windows installation paths, in priority order.
fn git_bash_candidates() -> Vec<PathBuf> {
    vec![
        PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Git\bin\bash.exe"),
        PathBuf::from(r"C:\ProgramData\chocolatey\bin\bash.exe"),
    ]
}

/// Is this `bash.exe` the WSL entry point rather than Git Bash?
///
/// WSL installs a stub in the Windows system directories. Invoking it
/// starts bash *inside* the WSL VM, where Windows filesystem paths do not
/// exist — for an agent tool that silently produces "file not found" on
/// paths that clearly exist, and for a human terminal it drops the user
/// into a different filesystem without saying so.
pub fn is_wsl_bash(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.contains("\\system32\\bash.exe") || lower.contains("\\syswow64\\bash.exe")
}

/// Locate a Git Bash installation: known paths first, then `where bash`,
/// skipping WSL entries. `None` on non-Windows platforms.
pub fn find_git_bash() -> Option<(String, String)> {
    if std::env::consts::OS != "windows" {
        return None;
    }
    for candidate in git_bash_candidates() {
        if candidate.exists() {
            let path = candidate.to_string_lossy().to_string();
            tracing::info!(path = %path, "found Git Bash at a known location");
            return Some(("bash".to_string(), path));
        }
    }
    if let Ok(output) = std::process::Command::new("where").arg("bash").output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if is_wsl_bash(trimmed) {
                tracing::debug!(path = %trimmed, "skipping the WSL bash entry from 'where bash'");
                continue;
            }
            tracing::info!(path = %trimmed, "found Git Bash on PATH");
            return Some(("bash".to_string(), trimmed.to_string()));
        }
    }
    tracing::debug!("Git Bash not found");
    None
}

/// `where <program>` (Windows) or a `$PATH` walk (Unix), first hit wins.
fn resolve_program(program: &str) -> Option<PathBuf> {
    if std::env::consts::OS == "windows" {
        let output = std::process::Command::new("where")
            .arg(program)
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let first = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
        return Some(PathBuf::from(first));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// Does `program` exist *and* answer? Used only for `pwsh`: PowerShell 7
/// is not always present, and a `where` hit alone would not prove it runs.
fn program_answers(program: &str, args: &[&str]) -> bool {
    std::process::Command::new(program)
        .args(args)
        .output()
        .is_ok()
}

/// The shell `$SHELL` names on this machine, per the long-standing rule the
/// runtime's command shell uses: `bash` / `zsh` anywhere in the value, else
/// `sh`. Defaults to `/bin/zsh` on macOS and `/bin/bash` elsewhere when the
/// variable is unset.
pub fn unix_env_shell() -> &'static str {
    let fallback = if std::env::consts::OS == "macos" {
        "/bin/zsh"
    } else {
        "/bin/bash"
    };
    let shell = std::env::var("SHELL").unwrap_or_else(|_| fallback.to_string());
    if shell.contains("bash") {
        "bash"
    } else if shell.contains("zsh") {
        "zsh"
    } else {
        "sh"
    }
}

/// Every shell this machine offers, in a stable order.
///
/// Windows: Git Bash (if found), PowerShell 7 (if it answers), Windows
/// PowerShell, `cmd`. Unix: `$SHELL`, then `bash` and `sh` when they are
/// different from it.
pub fn detect_shells() -> Vec<ShellCandidate> {
    let mut shells: Vec<ShellCandidate> = Vec::new();

    if std::env::consts::OS == "windows" {
        if let Some((program, path)) = find_git_bash() {
            shells.push(ShellCandidate {
                kind: ShellKind::GitBash,
                program,
                path: PathBuf::from(path),
            });
        }
        if program_answers("pwsh", &["--version"]) {
            let path = resolve_program("pwsh").unwrap_or_else(|| PathBuf::from("pwsh"));
            shells.push(ShellCandidate {
                kind: ShellKind::Pwsh,
                program: "pwsh".to_string(),
                path,
            });
        }
        // Windows PowerShell ships with the OS, so it is always a
        // candidate — the runtime's tool list has always offered a
        // PowerShell entry on every Windows box, and a machine where
        // `where powershell` fails would still resolve it from the
        // system directory at spawn time.
        shells.push(ShellCandidate {
            kind: ShellKind::WindowsPowerShell,
            program: "powershell".to_string(),
            path: resolve_program("powershell").unwrap_or_else(|| PathBuf::from("powershell")),
        });
        shells.push(ShellCandidate {
            kind: ShellKind::Cmd,
            program: "cmd".to_string(),
            path: std::env::var_os("ComSpec")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("cmd.exe")),
        });
    } else {
        let mut push_unix = |program: &str| {
            if shells
                .iter()
                .any(|c: &ShellCandidate| c.program == program)
            {
                return;
            }
            let Some(path) = resolve_program(program) else {
                return;
            };
            shells.push(ShellCandidate {
                kind: ShellKind::UnixShell,
                program: program.to_string(),
                path,
            });
        };
        push_unix(unix_env_shell());
        push_unix("bash");
        push_unix("sh");
    }

    tracing::debug!(
        count = shells.len(),
        shells = ?shells.iter().map(|s| s.program.as_str()).collect::<Vec<_>>(),
        "detected shells"
    );
    shells
}

/// The shell a **human** gets when they open a terminal on this machine
/// (ADR-130): PowerShell 7, then Git Bash, then Windows PowerShell, then
/// `cmd`; on Unix the `$SHELL` candidate first.
///
/// The ordering differs from [`detect_shells`] on purpose: the runtime's
/// tool list leads with Git Bash because agent scripts are POSIX, but a
/// person on Windows expects the platform's own shell.
///
/// `None` means the machine has no usable shell at all (a stripped
/// container). The node reports `shell_spawn_failed` then — it does not
/// fall back to spawning something arbitrary.
pub fn preferred_interactive() -> Option<ShellCandidate> {
    let shells = detect_shells();
    if std::env::consts::OS == "windows" {
        for kind in [
            ShellKind::Pwsh,
            ShellKind::GitBash,
            ShellKind::WindowsPowerShell,
            ShellKind::Cmd,
        ] {
            if let Some(found) = shells.iter().find(|c| c.kind == kind) {
                return Some(found.clone());
            }
        }
        return None;
    }
    shells.into_iter().next()
}

/// Shell by explicit program path — the node's `--shell <path>` operator
/// override (ADR-130 R5).
///
/// An override is used **verbatim**: the operator named a program, so the
/// kind is inferred for the interactive flags only, never for a
/// substitution. A path containing `bash` is treated as a POSIX shell; the
/// rest as the platform's own.
pub fn candidate_from_program(program: &str) -> ShellCandidate {
    let lower = program.to_ascii_lowercase();
    let kind = if lower.contains("bash") || lower.contains("zsh") || lower.ends_with("/sh") {
        ShellKind::UnixShell
    } else if lower.contains("pwsh") {
        ShellKind::Pwsh
    } else if lower.contains("powershell") {
        ShellKind::WindowsPowerShell
    } else if lower.contains("cmd") || std::env::consts::OS == "windows" {
        // An unrecognised program on Windows is treated as the platform
        // shell; on Unix as a POSIX shell. Same fallback, different family.
        ShellKind::Cmd
    } else {
        ShellKind::UnixShell
    };
    ShellCandidate {
        kind,
        program: program.to_string(),
        path: PathBuf::from(program),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detection_is_ordered_and_stable() {
        let first = detect_shells();
        let second = detect_shells();
        assert_eq!(first.len(), second.len());
        for (a, b) in first.iter().zip(second.iter()) {
            assert_eq!(a.kind, b.kind, "candidate order must not shuffle");
            assert_eq!(a.program, b.program);
        }
    }

    #[test]
    fn windows_candidates_carry_wsl_and_powershell_kinds() {
        if std::env::consts::OS == "windows" {
            // `cmd` is always there; Git Bash and pwsh are optional.
            assert!(detect_shells().iter().any(|c| c.kind == ShellKind::Cmd));
            // The runtime's tool list has always had a PowerShell entry on
            // Windows, so its absence is a regression, not a machine quirk.
            assert!(detect_shells().iter().any(|c| matches!(
                c.kind,
                ShellKind::Pwsh | ShellKind::WindowsPowerShell
            )));
            // No WSL stub ever lands in the list.
            for c in detect_shells() {
                assert!(!is_wsl_bash(&c.path.to_string_lossy()));
            }
        }
    }

    #[test]
    fn unix_env_shell_is_one_of_the_three() {
        assert!(matches!(unix_env_shell(), "bash" | "zsh" | "sh"));
    }

    #[test]
    fn interactive_args_are_not_command_flags() {
        // A Unix shell needs no flag: the PTY itself makes it interactive.
        let bash = candidate_from_program("/bin/bash");
        assert_eq!(bash.kind, ShellKind::UnixShell);
        assert!(bash.interactive_args().is_empty());
        assert!(!bash.interactive_args().contains(&"-c"));
        // Git Bash is told to be a login/interactive shell so `~/.bashrc`
        // applies the way a user expects.
        let git_bash = ShellCandidate {
            kind: ShellKind::GitBash,
            program: "bash".to_string(),
            path: PathBuf::from(r"C:\Program Files\Gitinash.exe"),
        };
        assert!(git_bash.interactive_args().contains(&"-i"));
        let pwsh = candidate_from_program("C:\\Program Files\\PowerShell\\7\\pwsh.exe");
        assert_eq!(pwsh.kind, ShellKind::Pwsh);
        assert!(!pwsh.interactive_args().contains(&"-Command"));
        // An override is used verbatim, never normalised to another path.
        assert_eq!(pwsh.program, "C:\\Program Files\\PowerShell\\7\\pwsh.exe");
    }

    #[test]
    fn git_bash_is_not_found_off_windows() {
        if std::env::consts::OS != "windows" {
            assert!(find_git_bash().is_none());
        }
    }
}