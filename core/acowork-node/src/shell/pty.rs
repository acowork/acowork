//! The PTY engine (ADR-130 §8) — the **only** module that touches
//! `portable-pty`.
//!
//! Two facts shape this file:
//!
//! 1. **PTY I/O is blocking.** `portable-pty` hands back `std::io::Read` /
//!    `std::io::Write`. Running either on a tokio worker starves the
//!    executor whenever the child is slow — the classic "the node
//!    occasionally freezes for a few seconds" bug. So each direction runs on
//!    its own plain OS thread and meets the async half at a bounded
//!    `tokio::sync::mpsc` channel.
//! 2. **The channels are bounded on purpose** ([`OUTPUT_QUEUE_DEPTH`]). A
//!    full queue blocks the reader thread, which stops draining the PTY,
//!    which fills the PTY buffer, which blocks the child's `write()`. That
//!    back-pressure chain is why `yes` cannot exhaust memory.
//!
//! `portable-pty` is referenced nowhere else in the crate (ADR-130 §7.4): if
//! the dependency is ever flagged, removing this file plus one `Cargo.toml`
//! line removes the feature, and the routes and frame protocol above it are
//! unaffected.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;

use acowork_core::shell_discovery::ShellCandidate;

use super::limits::{OUTPUT_QUEUE_DEPTH, READ_CHUNK};

/// Environment variables a shell may inherit.
///
/// An allowlist, not a blocklist: the node's own process environment holds
/// credentials (`ACOWORK_*`, the enrollment token, provider keys), and a
/// user typing `env` in a terminal must not be able to read them. Adding a
/// variable here is a deliberate decision about what a local shell may see.
const ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "PATHEXT",
    "HOME",
    "USERPROFILE",
    "USERNAME",
    "USER",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "SYSTEMROOT",
    "COMSPEC",
    "TEMP",
    "TMP",
    "TERM",
    "LANG",
    "LC_ALL",
    "SHELL",
];

/// What to spawn.
#[derive(Debug, Clone)]
pub struct PtySpec {
    pub shell: ShellCandidate,
    pub cols: u16,
    pub rows: u16,
    /// Working directory; the caller resolves "the user's home, else the
    /// node's home", so this module never guesses.
    pub cwd: Option<PathBuf>,
}

#[derive(Debug)]
pub struct PtySpawnError(pub String);

impl std::fmt::Display for PtySpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A live PTY child plus the two channels that reach it.
pub struct PtySession {
    master: Box<dyn portable_pty::MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    /// Bytes to feed the child's stdin.
    write_tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    /// Bytes the child wrote — `None` once [`Self::take_reader`] has been
    /// called (the read half is single-consumer by construction).
    read_rx: Option<tokio::sync::mpsc::Receiver<Vec<u8>>>,
    shell: ShellCandidate,
}

/// The child dies with its session.
///
/// Every exit path in `session_body` calls [`PtySession::kill`] explicitly, but
/// "every path remembers" is not a guarantee: a cancelled task, a panic, or a
/// future exit path that forgets would leave a live shell on the node with no
/// owner. `Drop` makes it structural — whatever drops the session kills the
/// child. `kill` stays (idempotent) for the paths that must do it before they
/// await.
impl Drop for PtySession {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

impl PtySession {
    /// Spawn the shell. Blocking calls are confined to the two threads this
    /// starts; the spawn itself is cheap (fork/exec, no I/O wait).
    pub fn spawn(spec: &PtySpec) -> Result<Self, PtySpawnError> {
        let pty_system = portable_pty::native_pty_system();
        let size = portable_pty::PtySize {
            rows: spec.rows,
            cols: spec.cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = pty_system
            .openpty(size)
            .map_err(|e| PtySpawnError(format!("openpty: {e}")))?;

        let mut cmd = portable_pty::CommandBuilder::new(&spec.shell.program);
        cmd.args(spec.shell.interactive_args());
        if let Some(cwd) = spec.cwd.as_ref() {
            cmd.cwd(cwd);
        }
        // An explicit empty environment, then the allowlist. `env_clear`
        // matters as much as the list: a future allowlist entry that is
        // simply forgotten must not silently inherit the whole parent env.
        cmd.env_clear();
        for (key, value) in sanitized_env() {
            cmd.env(key, value);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| PtySpawnError(format!("spawn {}: {e}", spec.shell.program)))?;
        // The slave handle must go, or the master never sees EOF when the
        // child exits (the terminal would stay "open" forever).
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| PtySpawnError(format!("pty reader: {e}")))?;
        let mut writer = pair
            .master
            .take_writer()
            .map_err(|e| PtySpawnError(format!("pty writer: {e}")))?;

        let (read_tx, read_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(OUTPUT_QUEUE_DEPTH);
        let (write_tx, mut write_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(OUTPUT_QUEUE_DEPTH);

        // Reader thread: PTY → async side. Ends on EOF or when the consumer
        // is gone (session torn down).
        std::thread::Builder::new()
            .name("acowork-shell-read".to_string())
            .spawn(move || {
                let mut buf = vec![0u8; READ_CHUNK];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if read_tx.blocking_send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        // EIO is the normal way a PTY reports "the child is
                        // gone" on Linux; anything else is equally terminal.
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| PtySpawnError(format!("reader thread: {e}")))?;

        // Writer thread: async side → PTY stdin. Flushed per write: an
        // interactive session that batches keystrokes looks broken.
        std::thread::Builder::new()
            .name("acowork-shell-write".to_string())
            .spawn(move || {
                while let Some(bytes) = write_rx.blocking_recv() {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                    if writer.flush().is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| PtySpawnError(format!("writer thread: {e}")))?;

        Ok(Self {
            master: pair.master,
            child,
            write_tx,
            read_rx: Some(read_rx),
            shell: spec.shell.clone(),
        })
    }

    /// The output stream. Take it once: a PTY has exactly one reader.
    pub fn take_reader(&mut self) -> Option<tokio::sync::mpsc::Receiver<Vec<u8>>> {
        self.read_rx.take()
    }

    /// A handle to the stdin channel.
    ///
    /// A cloneable `Sender` rather than an `async fn write(&self, …)`: an
    /// async method borrowing `&self` makes the caller's future `Send`-bound
    /// on `PtySession: Sync`, and it is not (`dyn MasterPty` is only `Send`).
    /// Sending through the handle keeps the session itself out of the await.
    pub fn writer(&self) -> tokio::sync::mpsc::Sender<Vec<u8>> {
        self.write_tx.clone()
    }

    /// Apply a new geometry. Best effort: a resize racing a dying child is
    /// not worth failing a session over.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let _ = self.master.resize(portable_pty::PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }

    /// Program name, for `ready.shell`.
    pub fn shell_name(&self) -> String {
        self.shell.display_name()
    }

    /// Terminate the child. Dropping the master closes the last fd — on Unix
    /// the kernel sends SIGHUP to the session's foreground process group,
    /// which is what takes a `vim` down with it.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }

    /// Has the child already exited? `Some(code)` means it is gone (and
    /// already reaped), `None` means it is still running.
    ///
    /// This exists because **the read half is not the authority on the child
    /// ending**. On Windows the ConPTY output pipe stays open after the shell
    /// exits, so `read()` never returns 0 and a session that only watched the
    /// reader would linger until the idle timeout — pressing `exit` in the
    /// terminal appeared to do nothing for twenty minutes. The child's own
    /// status is the fact; the pipe is a channel that happens to close on
    /// Unix.
    pub fn try_exit_code(&mut self) -> Option<Option<i32>> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(exit_code_of(status)),
            // Still running — or the poll failed, in which case `wait()` in
            // the tail is the backstop.
            Ok(None) | Err(_) => None,
        }
    }

    /// The child's process id, when the platform hands one out.
    pub fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// CPU time the child has burned so far — the only observable difference
    /// between "created" and "started".
    ///
    /// `None` means *unknown*, not "did not run": a platform that cannot answer
    /// must not turn the startup gate into a spawn failure. On Unix the answer
    /// is always `None` today; the failure this serves is ConPTY's (see
    /// [`STARTUP_LIVENESS`](super::limits::STARTUP_LIVENESS)).
    #[cfg(windows)]
    pub fn cpu_time(&self) -> Option<std::time::Duration> {
        cpu_time_of(self.child.process_id()?)
    }

    #[cfg(not(windows))]
    pub fn cpu_time(&self) -> Option<std::time::Duration> {
        None
    }

    /// Reap the child and report its exit code. Consumes the session, so it
    /// must be the last thing that happens to it.
    ///
    /// The caller kills the child first when it is the one ending the
    /// session; this only reaps it, so a shell that exited on its own keeps
    /// its real exit code.
    pub fn wait_exit_code(mut self) -> Option<i32> {
        match self.child.wait() {
            Ok(status) => exit_code_of(status),
            // The child could not be reaped (already gone and collected
            // elsewhere, or the platform refused): report "no code" rather
            // than pretending.
            Err(_) => None,
        }
    }
}

/// The cursor-position query ConPTY opens every session with.
///
/// ConPTY's console host asks the *terminal* for the cursor position before it
/// will paint, and the shell process does not execute a single instruction
/// until that answer arrives — measured: 0 ms of CPU, one thread, and the
/// banner only appears the instant the reply is written. The answer therefore
/// cannot be left to whoever happens to be holding the other end of the socket:
/// a client that closes, remounts or never mounts takes the shell's start with
/// it, and the failure looks exactly like a hung machine (see ADR-130 §8).
const CURSOR_QUERY: &[u8] = b"[6n";

/// The reply ConPTY accepts — the position the terminal is assumed to be at.
const CURSOR_REPLY: &[u8] = b"[1;1R";

/// Answers ConPTY's opening cursor-position query on the client's behalf, and
/// keeps the query out of the stream so nobody answers it twice.
///
/// Stateful because the query may straddle two reads: a tail that could still
/// become a query is held back for one round instead of being forwarded and
/// then answered by the client as well. Once answered, everything passes
/// through untouched — after the shell runs, `ESC[6n` belongs to whatever
/// full-screen program asked for it.
#[derive(Debug, Default)]
pub struct StartupFilter {
    carry: Vec<u8>,
    answered: bool,
}

impl StartupFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one PTY read. Returns what the client should see and, when this
    /// chunk completed the query, the bytes that must be written back to the
    /// PTY (exactly once per session).
    pub fn feed(&mut self, chunk: &[u8]) -> (Vec<u8>, Option<&'static [u8]>) {
        let mut data = std::mem::take(&mut self.carry);
        data.extend_from_slice(chunk);
        if self.answered {
            return (data, None);
        }
        let mut out = Vec::with_capacity(data.len());
        let mut i = 0;
        while i < data.len() {
            if data[i..].starts_with(CURSOR_QUERY) {
                // Everything after the query is real output: keep it.
                out.extend_from_slice(&data[i + CURSOR_QUERY.len()..]);
                self.answered = true;
                return (out, Some(CURSOR_REPLY));
            }
            let tail = &data[i..];
            if tail.len() < CURSOR_QUERY.len() && CURSOR_QUERY.starts_with(tail) {
                // Might be the start of a query: hold it, do not lose it.
                self.carry = tail.to_vec();
                return (out, None);
            }
            out.push(data[i]);
            i += 1;
        }
        (out, None)
    }

    /// Whatever is still held back, for the path that stops reading.
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.carry)
    }
}

/// CPU time any process has burned so far, by pid.
///
/// Split out of [`PtySession::cpu_time`] so the same measurement can be taken
/// of *this* process (see `shell::startup_gate` tests) — if the reading is
/// broken, the gate must be proven broken before it is trusted.
#[cfg(windows)]
pub fn cpu_time_of(pid: u32) -> Option<std::time::Duration> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: FFI on a borrowed pid. `OpenProcess` either fails (null) or
    // returns a handle this function closes on every path below; all four
    // FILETIME out-parameters are written by the call only when it succeeds.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut created: FILETIME = std::mem::zeroed();
        let mut exited: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let ticks = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
        // FILETIME counts 100 ns intervals.
        Some(std::time::Duration::from_nanos(
            ticks(kernel).saturating_add(ticks(user)) * 100,
        ))
    }
}

/// What one look at a freshly spawned child says about it having started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupVerdict {
    /// It has executed: this is a live shell, let the session proceed.
    Running,
    /// Not yet — keep looking until the gate's deadline.
    Silent,
    /// It is already gone, with this exit code (`None` = no code available).
    Exited(Option<i32>),
    /// The platform cannot tell (see [`PtySession::cpu_time`]): the gate has
    /// nothing to judge, so it must not judge.
    Unknown,
}

/// Judge one observation of a spawned child.
///
/// Pure and total so the interesting case — "created but never executed" —
/// is testable without a wedged process: an exit code wins over everything,
/// then CPU time, and "cannot tell" is never treated as "did not start".
pub fn judge_startup(cpu: Option<std::time::Duration>, exit: Option<Option<i32>>) -> StartupVerdict {
    if let Some(code) = exit {
        return StartupVerdict::Exited(code);
    }
    match cpu {
        // Any executed instruction at all — the loader alone burns milliseconds.
        Some(cpu) if !cpu.is_zero() => StartupVerdict::Running,
        Some(_) => StartupVerdict::Silent,
        None => StartupVerdict::Unknown,
    }
}

/// portable-pty reports "no code" as `u32::MAX` when the child died from a
/// signal; the protocol carries `Option<i32>` so the client can say
/// "terminated" rather than invent a number.
fn exit_code_of(status: portable_pty::ExitStatus) -> Option<i32> {
    let code = status.exit_code();
    if code == u32::MAX || code > i32::MAX as u32 {
        None
    } else {
        Some(code as i32)
    }
}

/// The environment a shell child is allowed to inherit (ADR-130 S3).
///
/// Keys are matched case-insensitively (Windows environment variables are),
/// and empty values are dropped — an empty `PATH` breaks command lookup in a
/// way that looks like a broken machine.
///
/// Belt and braces on `ACOWORK_`: the allowlist already excludes it, but the
/// check is spelled out so a future "just add everything that starts with
/// ACOWORK_" mistake has a test to fail against.
pub fn sanitized_env() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (key, value) in std::env::vars() {
        if value.is_empty() {
            continue;
        }
        let upper = key.to_ascii_uppercase();
        if upper.starts_with("ACOWORK_") {
            continue;
        }
        if ENV_ALLOWLIST.contains(&upper.as_str()) {
            out.insert(key, value);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_startup_cursor_query_is_answered_by_the_node_not_the_client() {
        // The query must not be forwarded: a client that sees it replies too,
        // and that second reply lands at the prompt as literal input.
        let mut filter = StartupFilter::new();
        let (kept, reply) = filter.feed(b"[6nbanner");
        assert_eq!(kept, b"banner");
        assert_eq!(reply, Some(b"[1;1R".as_slice()));
    }

    #[test]
    fn the_query_is_answered_once_and_never_filtered_again() {
        let mut filter = StartupFilter::new();
        assert!(filter.feed(b"[6n").1.is_some());
        // A later query belongs to a full-screen program: forward it, do not
        // answer for it.
        let (kept, reply) = filter.feed(b"[6n");
        assert_eq!(kept, b"[6n");
        assert_eq!(reply, None);
    }

    #[test]
    fn a_startup_chunk_without_a_query_passes_through_whole() {
        let mut filter = StartupFilter::new();
        let (kept, reply) = filter.feed(b"Microsoft Windows
");
        assert_eq!(kept, b"Microsoft Windows
");
        assert_eq!(reply, None);
    }

    #[test]
    fn a_query_split_across_reads_is_still_answered_and_not_lost() {
        // ConPTY writes the four bytes in one go, but a filter that only works
        // on that coincidence would be waiting to break.
        let mut filter = StartupFilter::new();
        let (a, ra) = filter.feed(b"");
        let (b, rb) = filter.feed(b"[6");
        let (c, rc) = filter.feed(b"nbanner");
        assert_eq!((a.len(), ra, b.len(), rb), (0, None, 0, None));
        assert_eq!(c, b"banner");
        assert_eq!(rc, Some(b"[1;1R".as_slice()));
    }

    #[test]
    fn held_back_bytes_are_never_silently_dropped() {
        let mut filter = StartupFilter::new();
        let (kept, _) = filter.feed(b"done[");
        assert_eq!(kept, b"done");
        assert_eq!(filter.finish(), b"[");
    }

    #[test]
    fn a_child_that_burned_any_cpu_has_started() {
        // The loader alone burns milliseconds, so the smallest non-zero
        // observation is already proof of execution.
        assert_eq!(
            judge_startup(Some(std::time::Duration::from_millis(1)), None),
            StartupVerdict::Running
        );
    }

    #[test]
    fn a_child_with_no_cpu_and_no_exit_is_only_silent_so_far() {
        // `Silent` is "not yet", never "broken": the loop decides when the
        // deadline has passed.
        assert_eq!(
            judge_startup(Some(std::time::Duration::ZERO), None),
            StartupVerdict::Silent
        );
    }

    #[test]
    fn an_exit_code_wins_over_cpu_time() {
        // A child can burn CPU and then die; reporting `Running` there would
        // hand the client a terminal whose process is already gone.
        assert_eq!(
            judge_startup(Some(std::time::Duration::from_millis(500)), Some(Some(1))),
            StartupVerdict::Exited(Some(1))
        );
        assert_eq!(
            judge_startup(None, Some(None)),
            StartupVerdict::Exited(None),
            "a signal death has no code, and that is still an exit"
        );
    }

    #[test]
    fn a_platform_with_no_answer_must_not_be_judged() {
        // Unix today. Turning "cannot tell" into "did not start" would kill
        // working shells on every platform whose CPU accounting is missing.
        assert_eq!(judge_startup(None, None), StartupVerdict::Unknown);
    }

    #[test]
    fn sanitized_env_carries_no_credentials() {
        let env = sanitized_env();
        for key in env.keys() {
            assert!(
                !key.to_ascii_uppercase().starts_with("ACOWORK_"),
                "`{key}` must never reach a shell child"
            );
        }
        // Nothing outside the allowlist slipped through, whatever this
        // machine's environment happens to contain.
        for key in env.keys() {
            assert!(
                ENV_ALLOWLIST.contains(&key.to_ascii_uppercase().as_str()),
                "`{key}` is not in the allowlist"
            );
        }
    }

    #[test]
    fn sanitized_env_keeps_an_empty_value_out() {
        // Simulate the rule directly: an empty value would otherwise be
        // inherited as "" and shadow a valid one.
        let env = sanitized_env();
        for (key, value) in &env {
            assert!(!value.is_empty(), "`{key}` has an empty value");
        }
    }

    #[test]
    fn sanitized_env_keeps_path_when_the_parent_has_it() {
        if std::env::var_os("PATH").is_some() {
            let env = sanitized_env();
            assert!(
                env.keys().any(|k| k.eq_ignore_ascii_case("PATH")),
                "PATH must survive: without it the shell cannot find commands"
            );
        }
    }

    /// The end-to-end byte path (ADR-130 §13): a real child on a real PTY,
    /// one line in, the echo back out.
    ///
    /// The shell is named explicitly rather than detected: `pwsh` starts
    /// PSReadLine, which issues a Device-Status-Report (`ESC[6n`) and waits
    /// for the terminal to answer before drawing a prompt — a real client
    /// (xterm.js) replies, this test does not, so `pwsh` would look broken
    /// for reasons that have nothing to do with the PTY. `cmd` and `sh` have
    /// no such handshake.
    #[test]
    fn pty_round_trip() {
        let shell = if std::env::consts::OS == "windows" {
            acowork_core::shell_discovery::candidate_from_program("cmd")
        } else {
            match acowork_core::shell_discovery::preferred_interactive() {
                Some(shell) => shell,
                None => return, // a machine with no shell at all
            }
        };
        let spec = PtySpec {
            shell,
            cols: 100,
            rows: 30,
            cwd: None,
        };
        let mut session = match PtySession::spawn(&spec) {
            Ok(s) => s,
            Err(e) => {
                // Windows without ConPTY (Win10 < 1809) is out of scope
                // (ADR-130 R5).
                eprintln!("skipping: PTY spawn failed: {e}");
                return;
            }
        };
        let mut reader = session.take_reader().expect("reader");
        session.resize(120, 40);

        // CRLF is what both readers expect: ICRNL maps it on Unix and
        // cmd needs it on Windows.
        let line: &[u8] = b"echo acowork-pty-ok\r\n";
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let stdin = session.writer();
            assert!(stdin.send(line.to_vec()).await.is_ok());
            let mut seen = String::new();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while std::time::Instant::now() < deadline {
                if let Ok(Some(chunk)) =
                    tokio::time::timeout(std::time::Duration::from_millis(500), reader.recv()).await
                {
                    let text = String::from_utf8_lossy(&chunk).to_string();
                    // ConPTY opens the session by asking the *terminal*
                    // for its cursor position (DSR, `ESC[6n`) and waits
                    // for the answer before painting anything. A real
                    // client (xterm.js) replies; without a reply the
                    // screen stays empty. Answering here is what makes
                    // this a PTY test rather than a handshake test.
                    if text.contains("\u{1b}[6n") {
                        let _ = stdin.send(b"\x1b[1;1R".to_vec()).await;
                    }
                    seen.push_str(&text);
                    if seen.contains("acowork-pty-ok") {
                        break;
                    }
                }
            }
            assert!(
                seen.contains("acowork-pty-ok"),
                "the shell never echoed the marker; got: {seen:?}"
            );
        });

        session.kill();
        let _ = session.wait_exit_code();
    }
}


