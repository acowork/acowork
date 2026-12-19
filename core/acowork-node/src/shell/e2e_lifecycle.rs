//! Session lifecycle and flow control, over a real socket + a real PTY
//! (ADR-130 §13 — the rows the review found missing).
//!
//! The channel test next door proves "a session works". These prove the ways a
//! session *ends* and the one way it is stressed, because those are the paths
//! nobody exercises by hand:
//!
//! - the idle watchdog and the hard-lifetime ceiling (both compressed through
//!   `SessionLimits`, which is why that struct exists — a 20-minute timeout is
//!   not testable otherwise);
//! - node shutdown, which must say `node_shutdown` rather than look like a
//!   client that vanished;
//! - a shell that exits on its own, which must carry the real exit code — and
//!   which is the case that exposed the ConPTY fact in `PtySession::try_exit_code`;
//! - an oversized frame from a peer that is not the Gateway: 1009, not 1000;
//! - a flood bigger than both bounded queues, which must arrive whole and in
//!   order — that is the property "backpressure, not unbounded growth" buys.

use std::net::SocketAddr;
use std::time::Duration;

use crate::adapter::http::state::NodeHttpState;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

use super::limits::{SessionLimits, MAX_FRAME_BYTES};
use super::session::ShellRegistry;

struct Harness {
    state: NodeHttpState,
    addr: SocketAddr,
}

/// Build + serve a node whose shell table has compressed timeouts.
async fn harness(limits: SessionLimits) -> Harness {
    let home = tempfile::tempdir().unwrap();
    // The temp dir must outlive the node: `shell_cwd` falls back to it.
    let home_path = home.keep();
    let mut state = super::e2e_channel::state_for_test(&home_path);
    state.shell = std::sync::Arc::new(ShellRegistry::with_limits(
        super::limits::MAX_SESSIONS_PER_NODE,
        limits,
    ));
    let addr = super::e2e_channel::serve(state.clone()).await;
    Harness { state, addr }
}

async fn open(addr: SocketAddr) -> super::e2e_channel::Ws {
    super::e2e_channel::connect(addr, Some(super::e2e_channel::TOKEN), "").await
}

/// A reclaim window short enough to test and long enough to survive a loaded
/// machine: the whole suite runs in parallel with 260 other tests, and a
/// 600 ms idle timeout was reclaimed before the client had even seen `ready`
/// when the runner was busy. Three seconds changes nothing about the property
/// and removes the flake.
fn fast_idle() -> SessionLimits {
    SessionLimits {
        idle: Duration::from_secs(3),
        max_lifetime: Duration::from_secs(120),
        watchdog_tick: Duration::from_millis(100),
        // Only the limits this test is *about* are pinned; a new limit keeps
        // its production default instead of breaking every harness here.
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_idle_watchdog_reclaims_a_quiet_session() {
    let h = harness(fast_idle()).await;
    let mut ws = open(h.addr).await;
    assert_eq!(
        super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await["t"],
        "ready"
    );

    // Say nothing at all: the prompt output settles, then the session is idle.
    let exit = super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await;
    assert_eq!(exit["t"], "exit", "got {exit}");
    assert_eq!(exit["reason"], "idle_timeout");
    // The slot came back on its own — the whole point of the RAII guard.
    super::e2e_channel::assert_slot_released(&h.state).await;
}

/// Traffic that does not depend on the shell printing anything: an empty
/// Enter is stdin activity (it resets the idle timer) and every shell tolerates
/// it at a prompt. Proving "not idle" by asking the *shell* to print would
/// measure the shell's startup latency as much as the watchdog's arithmetic.
const KEEPALIVE_INPUT: &[u8] = b"\r\n";

/// Keepalive limits compressed so the half-open path is provable in seconds.
fn fast_keepalive() -> SessionLimits {
    SessionLimits {
        ping_interval: Duration::from_millis(300),
        pong_patience: Duration::from_millis(800),
        ..Default::default()
    }
}

/// The half-open connection: the socket still looks open, but nothing comes
/// back — no Pong, no bytes. That is the one case the pong rule may reclaim.
///
/// The client stops polling its socket after `ready`, so the node's Pings are
/// never read and no Pong can exist: the same silence a vanished peer leaves.
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_never_answers_a_ping_is_reclaimed_once_it_is_also_silent() {
    let h = harness(fast_keepalive()).await;
    let mut ws = open(h.addr).await;
    assert_eq!(
        super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await["t"],
        "ready"
    );

    // Held open, never polled again.
    let _silent_peer = ws;
    super::e2e_channel::assert_slot_released(&h.state).await;
}

/// The other half of the rule: a peer that misses every Pong but keeps sending
/// bytes is **not** dead. A late answer is backpressure, and inbound traffic is
/// life — so a busy client that never reads its socket must survive.
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_misses_pongs_but_keeps_sending_is_not_reclaimed() {
    let h = harness(fast_keepalive()).await;
    let mut ws = open(h.addr).await;
    assert_eq!(
        super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await["t"],
        "ready"
    );

    // Typing without reading: writes keep the session visibly alive while the
    // unanswered Pings pile up. Five patience windows' worth of it.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    let mut ticker = tokio::time::interval(Duration::from_millis(150));
    while tokio::time::Instant::now() < deadline {
        ticker.tick().await;
        if ws
            .send(Message::Binary(KEEPALIVE_INPUT.to_vec().into()))
            .await
            .is_err()
        {
            panic!("the node closed a session that was still sending");
        }
    }
    assert_eq!(
        h.state.shell.len(),
        1,
        "an unanswered Ping plus inbound traffic is not death"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_lifetime_ceiling_reclaims_a_session_that_never_goes_idle() {
    let h = harness(SessionLimits {
        // Idle can never fire inside a test: the ceiling is the only limit
        // that can be reached, so `idle_timeout` *is* the ceiling's report.
        idle: Duration::from_secs(600),
        max_lifetime: Duration::from_millis(2000),
        watchdog_tick: Duration::from_millis(100),
        ..Default::default()
    })
    .await;
    let mut ws = open(h.addr).await;
    super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await;

    // Keep the session visibly busy while the ceiling expires, and watch for
    // the exit frame at the same time.
    let mut typed = 0usize;
    let mut why = String::from("deadline");
    let mut exit: Option<Value> = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(40);
    let mut ticker = tokio::time::interval(Duration::from_millis(150));
    while std::time::Instant::now() < deadline {
        tokio::select! {
            _ = ticker.tick() => {
                if ws
                    .send(Message::Binary(KEEPALIVE_INPUT.to_vec().into()))
                    .await
                    .is_err()
                {
                    why = "send failed".into();
                    break;
                }
                typed += 1;
            }
            msg = ws.next() => {
                match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        super::e2e_channel::answer_dsr(
                            &mut ws,
                            &String::from_utf8_lossy(&bytes),
                        )
                        .await;
                    }
                    Some(Ok(Message::Text(text))) => {
                        let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                        if frame["t"] == "exit" {
                            exit = Some(frame);
                            break;
                        }
                    }
                    Some(Err(e)) => {
                        why = format!("socket error: {e}");
                        break;
                    }
                    None => {
                        why = "socket closed".into();
                        break;
                    }
                    // Ping / Pong / anything else: liveness plumbing, not a
                    // session event.
                    Some(Ok(_)) => {}
                }
            }
        }
    }
    let exit = exit.unwrap_or_else(|| panic!("the lifetime ceiling never fired (typed={typed}, why={why})"));
    assert_eq!(exit["reason"], "idle_timeout", "got {exit}");
    // Belt and braces: traffic really was flowing. The count is `>= 1`, not
    // `>= 3`, because the ticker is at the mercy of the test runner's
    // scheduler — and the property under test does not depend on how many
    // inputs landed: with `idle` at ten minutes, nothing but the ceiling can
    // have produced this exit.
    assert!(typed >= 1, "no input reached the session at all");
    super::e2e_channel::assert_slot_released(&h.state).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn node_shutdown_ends_sessions_with_its_own_reason() {
    let h = harness(SessionLimits::default()).await;
    let mut ws = open(h.addr).await;
    assert_eq!(
        super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await["t"],
        "ready"
    );

    // What `NodeControlPlane::shutdown` does before it waits out the grace.
    h.state.shell.shutdown_all();

    let exit = super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await;
    assert_eq!(exit["t"], "exit", "got {exit}");
    assert_eq!(
        exit["reason"], "node_shutdown",
        "a shutdown must not be reported as a vanished client: {exit}"
    );
    super::e2e_channel::assert_slot_released(&h.state).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shell_that_exits_reports_its_real_exit_code() {
    let h = harness(SessionLimits::default()).await;
    let mut ws = open(h.addr).await;
    super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await;
    super::e2e_channel::settle(&mut ws).await;

    ws.send(Message::Binary(b"exit\r\n".to_vec().into()))
        .await
        .unwrap();

    // `exit` typed at the prompt is the shell ending itself. On Windows the
    // ConPTY read half never reports EOF for it, so this test is the reason
    // `run_session` polls the child's own status.
    let exit = super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await;
    assert_eq!(exit["t"], "exit", "got {exit}");
    assert_eq!(exit["reason"], "shell_exited", "got {exit}");
    assert_eq!(exit["code"], 0, "a clean `exit` must report code 0: {exit}");
    super::e2e_channel::assert_slot_released(&h.state).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_client_frame_closes_with_1009() {
    let h = harness(SessionLimits::default()).await;
    let mut ws = open(h.addr).await;
    super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await;
    super::e2e_channel::settle(&mut ws).await;

    // One byte over the documented ceiling. The Gateway clamps first, so
    // reaching this path means a peer that is not the Gateway.
    let oversized = vec![b'x'; MAX_FRAME_BYTES + 1];
    ws.send(Message::Binary(oversized.into())).await.unwrap();

    let mut code = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(45);
    while std::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(10), ws.next()).await {
            Ok(Some(Ok(Message::Close(frame)))) => {
                code = frame.map(|f| u16::from(f.code));
                break;
            }
            Ok(Some(Ok(_))) => {}
            _ => break,
        }
    }
    assert_eq!(code, Some(1009), "expected a 1009 close, got {code:?}");
}

/// A numbered-line generator for whichever shell the harness actually runs.
///
/// The command goes to the shell that is *already* running instead of nesting
/// `powershell -Command "..."` inside it: a nested command inherits the outer
/// shell's quoting, and the first version of this test silently expanded `$b`
/// in the outer pwsh and then measured a PowerShell parse error for two
/// minutes. Generating the flood in the shell's own syntax has no quoting seam.
/// How much of the accumulation the flood loop re-scans per chunk.
const FLOOD_TAIL_SCAN: usize = 64 * 1024;

/// Start of the last `window` bytes of `s`, snapped forward to a char boundary.
fn tail_start(s: &str, window: usize) -> usize {
    let from = s.len().saturating_sub(window);
    (from..s.len())
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(s.len())
}

/// Drop CSI (`ESC [ … letter`) and OSC (`ESC ] … BEL/ST`) so ConPTY repaint
/// noise cannot split an `L00001` token across escape boundaries.
fn strip_conpty_escapes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != 0x1b {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'[' => {
                i += 1;
                while i < bytes.len() && !bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            b']' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            _ => {
                // Lone ESC + next byte (e.g. ESC M): drop both.
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn flood_command() -> &'static str {
    use acowork_core::shell_discovery::{preferred_interactive, ShellKind};
    // Must match the shell the harness actually spawns (`preferred_interactive`),
    // not `detect_shells().first()` — on Windows those lists lead with different
    // candidates (Pwsh vs Git Bash), and a POSIX `seq` flood against pwsh yields
    // zero numbered lines.
    match preferred_interactive().map(|c| c.kind) {
        // 20 000 lines of ~35 bytes ≈ 700 KiB, nearly three times the reader
        // queue (32 × 8 KiB), so it cannot have been buffered whole.
        Some(ShellKind::Pwsh) | Some(ShellKind::WindowsPowerShell) => {
            // Space after the token is load-bearing: the parser splits on
            // non-alphanumeric, so `L00001xxx` would not parse as a number.
            "1..20000|%{[Console]::Out.Write(('L{0:d5} '-f $_)+('x'*28));[Console]::Out.Write([char]10)}"
        }
        Some(ShellKind::Cmd) => "for /L %i in (1,1,20000) do @echo L%i xxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        _ => "seq -f 'L%05g xxxxxxxxxxxxxxxxxxxxxxxxxxxx' 1 20000",
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flood_above_the_queue_depth_arrives_whole_and_in_order() {
    let h = harness(SessionLimits::default()).await;
    let mut ws = open(h.addr).await;
    super::e2e_channel::next_control(&mut ws, Duration::from_secs(45)).await;
    super::e2e_channel::settle(&mut ws).await;

    ws.send(Message::Binary(format!("{}\r\n", flood_command()).into_bytes().into()))
        .await
        .unwrap();

    // Parse line tokens (`L00001`, …) rather than matching a byte blob: ConPTY
    // repaints the screen with escape sequences whose digits corrupt any raw
    // digit projection. Strip CSI/OSC noise first so an `L`-prefixed token
    // that ConPTY split with `\x1b[…m` re-forms; escape digits alone cannot
    // forge a leading `L`.
    let mut raw = String::new();
    // pwsh-through-ConPTY is slower than seq/bash; 120s left the flood mid-way
    // on a loaded Windows runner (~12k of 20k lines).
    let deadline = std::time::Instant::now() + Duration::from_secs(240);
    while std::time::Instant::now() < deadline {
        let msg = match tokio::time::timeout(Duration::from_secs(45), ws.next()).await {
            Ok(Some(Ok(msg))) => msg,
            _ => break,
        };
        if let Message::Binary(bytes) = msg {
            let chunk = String::from_utf8_lossy(&bytes).to_string();
            super::e2e_channel::answer_dsr(&mut ws, &chunk).await;
            raw.push_str(&chunk);
            // Look for the last marker in the tail only. `strip_conpty_escapes`
            // copies its input, so cleaning the whole accumulation per chunk is
            // quadratic: on a loaded runner this client alone fell tens of
            // seconds behind, which is long enough for the node to read its own
            // keepalive as a dead peer — the test then fails for the *client's*
            // reason. The full buffer is still checked below.
            let from = tail_start(&raw, FLOOD_TAIL_SCAN);
            if strip_conpty_escapes(&raw[from..]).contains("L20000") {
                break;
            }
        }
    }

    let cleaned = strip_conpty_escapes(&raw);
    let lines: Vec<u32> = cleaned
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter_map(|tok| tok.strip_prefix('L').and_then(|n| n.parse::<u32>().ok()))
        .collect();
    assert!(
        lines.len() >= 10_000,
        "only {} numbered lines arrived ({} raw bytes, {} cleaned; sample={:?})",
        lines.len(),
        raw.len(),
        cleaned.len(),
        cleaned.chars().take(200).collect::<String>()
    );
    // In order, no duplication, no gap: the flood was delivered as written,
    // which is what "the queue blocked and resumed" means observably.
    for pair in lines.windows(2) {
        assert_eq!(
            pair[1],
            pair[0] + 1,
            "out-of-order or dropped line at {pair:?}"
        );
    }
    // The first line shares a frame with the prompt repaint, so ConPTY may
    // interleave it with escape sequences; from line 2 the stream is clean and
    // the windows check above has already proved there are no gaps.
    assert!(lines[0] <= 2, "the flood started at line {}", lines[0]);
    assert_eq!(
        *lines.last().unwrap(),
        20_000,
        "the flood did not finish ({} lines)",
        lines.len()
    );

    // And the session is still usable: a flood is not allowed to wedge it.
    let out = super::e2e_channel::echo_line(&mut ws, "after-the-flood").await;
    assert!(out.contains("after-the-flood"), "session wedged: {out:?}");
}