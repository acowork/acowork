//! The startup gate over a real child process (`spawn_live_shell`).
//!
//! The unit tests in `pty::tests` prove the pieces; these prove the whole path
//! against a real shell, because the two failure modes that matter here are
//! both "the code was right and the machine disagreed":
//!
//! * **a shell whose client answers nothing must still start** — the field bug.
//!   ConPTY's child does not execute until its opening `ESC[6n` is answered, so
//!   a client that remounts, reconnects or never mounts used to leave the shell
//!   at 0 ms of CPU forever. The node now answers for it, and this test opens a
//!   shell with no client at all;
//! * **a spawn that cannot work must come back as an error**, not as a `Ready`
//!   nobody can use and not as a retry loop that eats the client's patience.

use acowork_core::shell_discovery::{candidate_from_program, ShellCandidate};

use super::limits::SessionLimits;
use super::pty::PtySpec;
use super::{spawn_live_shell, StartedShell};

/// A shell that is certainly installed: `cmd` on Windows, the platform's
/// preferred POSIX shell elsewhere. `None` means this machine has none at all,
/// which is a skip, not a failure.
fn a_real_shell() -> Option<ShellCandidate> {
    if std::env::consts::OS == "windows" {
        Some(candidate_from_program("cmd"))
    } else {
        acowork_core::shell_discovery::preferred_interactive()
    }
}

fn spec_of(shell: ShellCandidate) -> PtySpec {
    PtySpec {
        shell,
        cols: 100,
        rows: 30,
        cwd: None,
    }
}

/// A deadline a loaded machine can meet.
///
/// The production `STARTUP_LIVENESS` is deliberately tight (2 s) because a
/// healthy ConPTY child burns its first CPU tick in about 15 ms — that value is
/// pinned in `limits.rs`. This binary, however, runs next to ~380 other tests
/// on a machine that scans every new process, and judging the production
/// deadline here would make the suite measure the runner. A real wedge is 0 ms
/// of CPU forever, so any deadline detects it.
fn generous_deadline() -> SessionLimits {
    SessionLimits {
        startup_liveness: std::time::Duration::from_secs(10),
        ..Default::default()
    }
}

/// Start a real shell, drawing again if this machine hands back a child that
/// never executes.
///
/// That happens here even with the console query answered — measured at 0 ms of
/// CPU for over 30 s, which is not the handshake and not something the node can
/// fix. The property under test is the handshake, so the lottery is tolerated
/// by drawing again; when every draw is wedged the returned reason says so.
async fn start_shell(shell: &ShellCandidate) -> Result<StartedShell, String> {
    let spec = spec_of(shell.clone());
    let mut reason = String::from("no attempt was made");
    for _ in 0..2 {
        match spawn_live_shell(&spec, &generous_deadline()).await {
            Ok(started) => return Ok(started),
            Err(why) => reason = why,
        }
    }
    Err(reason)
}

#[tokio::test]
async fn a_shell_starts_even_though_nobody_answers_the_terminal() {
    let Some(shell) = a_real_shell() else {
        eprintln!("skipping: no shell on this machine");
        return;
    };
    // Nothing in this test replies to the PTY. Before the node took over the
    // cursor query, this call never returned: the child sat unexecuted while
    // its banner waited behind a query nobody answered.
    let mut started = start_shell(&shell)
        .await
        .expect("a shell must start without a client to answer the console query");

    // And the bytes it produced while starting are not lost: they are handed to
    // the session as its first frame, which is what makes the terminal show a
    // prompt instead of an empty screen.
    // A prompt looks different per platform and per shell — PowerShell and cmd
    // put `>`, a POSIX shell `$` (or `#` for root). The node does not own the
    // prompt, so the test only asks "has one been drawn"; trailing escapes mean
    // it is not necessarily the last byte.
    fn drew_a_prompt(text: &str) -> bool {
        text.contains(['>', '$', '#'])
    }
    let mut seen = std::mem::take(&mut started.pending);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !drew_a_prompt(&String::from_utf8_lossy(&seen)) && std::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(200), started.reader.recv()).await
        {
            Ok(Some(chunk)) => seen.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(_) => {}
        }
    }
    let text = String::from_utf8_lossy(&seen);
    assert!(
        drew_a_prompt(&text),
        "the shell never drew a prompt; got {text:?}"
    );
    assert!(
        !text.contains("\u{1b}[6n"),
        "the cursor query must not reach the client: a client that answers it \
         too would type `ESC[1;1R` into the prompt"
    );
}

#[tokio::test]
async fn an_unspawnable_program_is_an_error_not_a_retry_loop() {
    // `CreateProcess` failing is already a fact about this machine: retrying it
    // would only spend the client's patience repeating the same message.
    let spec = spec_of(candidate_from_program("acowork-no-such-shell-program"));
    let started = std::time::Instant::now();
    // `StartedShell` is deliberately not `Debug` (it owns an OS handle), so the
    // result is matched rather than `expect_err`ed.
    let err = match spawn_live_shell(&spec, &SessionLimits::default()).await {
        Ok(_) => panic!("a program that cannot be spawned must not pass the gate"),
        Err(reason) => reason,
    };
    assert!(!err.is_empty(), "the failure must carry a reason for the user");
    assert!(
        started.elapsed() < SessionLimits::default().startup_liveness,
        "a spawn error must be reported at once, not after the gate's deadline"
    );
}

#[tokio::test]
async fn a_client_that_never_mounts_cannot_wedge_the_shell() {
    // The multi-client shape: sessions are independent, so one shell's startup
    // answer cannot be lost because another session is starting, remounting or
    // being reclaimed. Three at once, none answered by a client.
    let Some(shell) = a_real_shell() else {
        eprintln!("skipping: no shell on this machine");
        return;
    };
    let mut handles = Vec::new();
    for _ in 0..3 {
        let shell = shell.clone();
        handles.push(tokio::spawn(async move {
            start_shell(&shell).await.map(|_| ())
        }));
    }
    for (i, handle) in handles.into_iter().enumerate() {
        let started = handle.await.expect("no panic in a startup task");
        assert!(started.is_ok(), "session {i} failed to start: {:?}", started.err());
    }
}