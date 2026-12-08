//! The PTY engine (ADR-129 §9) — the **only** module that touches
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
//! `portable-pty` is referenced nowhere else in the crate (ADR-129 §7.4): if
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

/// The environment a shell child is allowed to inherit (ADR-129 S3).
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

    /// The end-to-end byte path (ADR-129 §13): a real child on a real PTY,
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
                // (ADR-129 R5).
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


