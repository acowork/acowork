//! OS process operations shared by the agent reaper, the LSP relay
//! supervisor and the CLI: terminate, liveness and health probe.
//!
//! No node state and no policy — a pid goes in, a fact comes out.

use std::process::Stdio;

use crate::model::error::{NodeError, Result};


/// Kill a process by PID.
///
/// On Unix: sends SIGTERM via the `kill` command.
/// On Windows: uses `taskkill /F /T /PID` to forcefully terminate the
/// process tree.
pub async fn kill_agent_process(pid: u32) -> Result<()> {
    // A pid arrives from a persisted process table, so it is untrusted input
    // rather than a pid the kernel just handed us. `kill` takes a *signed*
    // pid: a u32 above `i32::MAX` reaches it as a negative number, and the
    // most negative reading is "signal every process this user owns" — on a
    // CI runner `kill 4294967295` SIGTERMed the runner itself and cancelled
    // the whole job. Refuse the wrap instead of forwarding it.
    if cfg!(unix) && (pid == 0 || pid > i32::MAX as u32) {
        return Err(NodeError::Lifecycle(format!(
            "refusing to kill invalid PID {}",
            pid
        )));
    }
    if cfg!(unix) {
        let output = tokio::process::Command::new("kill")
            .arg(pid.to_string())
            .output()
            .await
            .map_err(|e| {
                NodeError::Lifecycle(format!("Failed to execute kill for PID {}: {}", pid, e))
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(NodeError::Lifecycle(format!(
                "kill command failed for PID {}: {}",
                pid,
                stderr.trim()
            )));
        }
    } else {
        let output = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output()
            .await
            .map_err(|e| {
                NodeError::Lifecycle(format!(
                    "Failed to execute taskkill for PID {}: {}",
                    pid, e
                ))
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(NodeError::Lifecycle(format!(
                "taskkill command failed for PID {}: {}",
                pid,
                stderr.trim()
            )));
        }
    }

    tracing::info!("Killed process: PID {}", pid);
    Ok(())
}


/// Check if a process with the given PID is still running (async).
///
/// Linux: `/proc/{pid}`; Windows: `tasklist`; macOS/other: `ps -p`.
pub async fn check_health(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        tokio::fs::metadata(format!("/proc/{}", pid)).await.is_ok()
    } else if cfg!(windows) {
        match tokio::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {}", pid), "/NH"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .await
        {
            Ok(output) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                stdout.contains(&pid.to_string())
            }
            Err(_) => false,
        }
    } else {
        match tokio::process::Command::new("ps")
            .args(["-p", &pid.to_string()])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .await
        {
            Ok(output) => output.status.success(),
            Err(_) => false,
        }
    }
}

/// Synchronous process liveness check (no await, safe inside locks).
///
/// Linux: checks `/proc/{pid}` (instant). Other platforms: returns
/// `true` (assumes alive — self-corrects on next call).
#[cfg(target_os = "linux")]
pub fn is_process_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{}", pid)).exists()
}

#[cfg(not(target_os = "linux"))]
pub fn is_process_alive(_pid: u32) -> bool {
    true // fallback: assume alive if we have a PID record
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reaper's correctness rests on this answering honestly for a
    /// live process: a probe that reported "dead" for its own pid would
    /// make it fence off healthy Runtimes.
    #[tokio::test]
    async fn check_health_sees_this_test_process() {
        assert!(
            check_health(std::process::id()).await,
            "our own pid must read as alive"
        );
    }

    /// A pid that cannot exist must read as dead — the case the reaper
    /// uses to retire a unit whose process is gone.
    #[tokio::test]
    async fn check_health_reports_a_pid_that_cannot_exist_as_dead() {
        assert!(!check_health(u32::MAX).await);
    }

    /// Kill errors must be errors. Silently reporting success for a pid
    /// nobody killed would leave the caller's unit table believing a
    /// process is gone when it never was.
    #[tokio::test]
    async fn kill_reports_a_failure_for_a_pid_that_cannot_exist() {
        let err = kill_agent_process(u32::MAX)
            .await
            .expect_err("there is no such process to kill");
        assert!(
            matches!(err, NodeError::Lifecycle(_)),
            "kill failures are lifecycle errors: {err:?}"
        );
    }

    /// Documented fallback: off Linux the synchronous variant cannot ask
    /// the OS, so it assumes alive and self-corrects on the next async
    /// probe. Pinned because a caller relies on it never being a false
    /// "dead" inside a lock.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn is_process_alive_assumes_alive_off_linux() {
        assert!(is_process_alive(u32::MAX));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn is_process_alive_reads_proc() {
        assert!(is_process_alive(std::process::id()));
        assert!(!is_process_alive(u32::MAX));
    }
}
