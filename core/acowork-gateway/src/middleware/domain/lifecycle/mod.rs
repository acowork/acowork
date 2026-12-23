//! Lifecycle management module

pub mod advertise_watchdog;
pub mod agent_autostart;
pub mod doc_supervisor;
pub mod embed;
pub mod embed_supervisor;
pub mod memory_supervisor;
pub mod pm_supervisor;
pub mod process;
pub mod user_profile_sync;
pub mod user_supervisor;

/// The last `max_lines` lines of a supervised child's log file.
///
/// A grace timeout used to log a single line — "did not become ready within
/// 10s" — and nothing about *why*. The child's own stdout/stderr is already
/// redirected into `<log_dir>/<service>.log`, so the reason was on disk the
/// whole time; it just never reached the Gateway log (or the CI transcript,
/// which only shows the Gateway's). Returns an empty string when the file is
/// missing or unreadable — a diagnostic must never be the thing that fails.
pub(crate) fn child_log_tail(path: &std::path::Path, max_lines: usize) -> String {
    use std::io::BufRead;
    let Ok(file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut lines: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
        if lines.len() == max_lines {
            lines.pop_front();
        }
        lines.push_back(line);
    }
    lines.into_iter().collect::<Vec<_>>().join(" | ")
}
