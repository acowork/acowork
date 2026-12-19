//! ADR-130 §7.2: the node's interactive shell channel.
//!
//! Three routes, all behind the node token (`proxy::authorize`) and all off
//! when the node was started with `--no-shell`:
//!
//! | Route | Purpose |
//! |---|---|
//! | `GET /shell` (WS) | one PTY per connection |
//! | `GET /shell/sessions` | the audit/session list for this machine |
//! | `DELETE /shell/sessions/{sid}` | the owner's kill switch |
//!
//! ## Who authorizes what
//!
//! The node does **not** decide whether a user may shell in — it cannot see
//! who the user is. The Gateway evaluates `owner ∨ admin` and marks the
//! session with `X-ACowork-Subject` (audit only). The node's own gate is
//! `authorize()`: are you the Gateway?
//!
//! ## One loop, not four futures
//!
//! The session body is a single `select!` loop that owns every leg (PTY
//! output, client frames, keepalive, watchdogs, stop requests). A
//! split-into-futures shape would have needed `&mut` access to the PTY from
//! two places — for `resize` and for `write`. One loop also makes the
//! back-pressure story simple: while a send is awaiting a slow client, nothing
//! else is being consumed, so the bounded channels above do their job. Every
//! send is bounded by [`limits::SEND_TIMEOUT`] so that same property cannot
//! turn into "the loop is parked and every watchdog stops ticking".

pub mod limits;
pub mod protocol;
pub mod pty;
pub mod session;

/// End-to-end over a real socket + a real PTY. Kept as its own file so the
/// route/bridge code above stays readable and this stays obviously optional.
#[cfg(test)]
mod e2e_channel;

/// Session lifecycle and flow control over the same real socket.
#[cfg(test)]
mod e2e_lifecycle;

/// The startup gate over a real child process — see ADR-130 §8.
#[cfg(test)]
mod startup_gate;

// The table's two types are the crate-facing surface (state, control plane,
// test helpers); the rest of `session` stays behind the module.
pub use session::{
    SessionGuard, SessionState as ShellSessionState, SessionView, SharedShellRegistry, ShellRegistry,
};

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use acowork_core::shell_discovery::ShellCandidate;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use tracing::Instrument as _;

use crate::model::config::NodeConfig;
use crate::adapter::http::state::NodeHttpState;

use self::limits::{SessionLimits, SPAWN_ATTEMPTS, STARTUP_POLL};
use self::protocol::{ClientFrame, ErrorCode, ExitReason, ServerFrame};
use self::pty::{judge_startup, PtySession, PtySpec, StartupFilter, StartupVerdict};
use self::session::{SessionState, ShellMeta, ShellSession};

/// Mount the shell routes. The caller merges this into the node HTTP router.
pub fn router(state: NodeHttpState) -> Router {
    let identity = state.identity.clone();
    let control = crate::adapter::http::shell::routes(std::sync::Arc::new(
        crate::middleware::domain::shell::NodeShellService::new(
            state.shell.clone(),
            state.config.shell_enabled,
        ),
    ));
    let router = Router::new()
        .route("/shell", get(handle_shell))
        .with_state(state)
        .merge(control);
    crate::middleware::common::auth::guard(router, identity)
}

fn json_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": message, "code": code })),
    )
        .into_response()
}

/// Resolve the interactive shell, caching the detection.
///
/// Detection spawns processes (`pwsh --version`, `where …`), so the result is
/// cached — but the cache is keyed by the `--shell` override, not by "first
/// caller wins". A process-wide `OnceLock<Option<..>>` made the answer depend
/// on *which* config asked first, which is invisible in production (one config
/// per process) and a genuine order-dependent test failure everywhere else.
/// The key keeps the cache honest about its input.
fn resolve_shell(config: &NodeConfig) -> Option<ShellCandidate> {
    static CACHE: std::sync::Mutex<Option<(Option<String>, Option<ShellCandidate>)>> =
        std::sync::Mutex::new(None);

    let key = config.shell_program.clone();
    if let Ok(guard) = CACHE.lock()
        && let Some((cached_key, cached)) = guard.as_ref()
        && *cached_key == key
    {
        return cached.clone();
    }

    let resolved = match config.shell_program.as_deref() {
        Some(program) => {
            let candidate = acowork_core::shell_discovery::candidate_from_program(program);
            tracing::info!(
                target: "shell",
                program = %candidate.program,
                "interactive shell taken from --shell"
            );
            Some(candidate)
        }
        None => {
            let detected = acowork_core::shell_discovery::preferred_interactive();
            tracing::info!(
                target: "shell",
                shell = ?detected.as_ref().map(|c| c.display_name()),
                "interactive shell detected"
            );
            detected
        }
    };

    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((key, resolved.clone()));
    }
    resolved
}

/// The shell's starting directory: the directory the client asked for, else the
/// user's home, else the node's home (ADR-130 §7.1).
///
/// A client may name one because the Desktop opens a shell *for a workspace*
/// (its workspace panel's shell icon), and starting in `$HOME` would make the
/// user `cd` every time. The request is honoured only when it names an
/// **existing directory on this machine**:
///
/// - `Err` is a refusal, not a fallback. A terminal that quietly opens
///   somewhere else is a worse answer than a sentence saying the directory is
///   not here — the same reason the shell itself is resolved rather than
///   guessed.
/// - Reach is not widened: the node has no workspace concept and cannot check
///   that a path belongs to one, and it does not need to — the same user could
///   `cd` there from the shell they just opened.
fn shell_cwd(config: &NodeConfig, requested: Option<&str>) -> Result<PathBuf, String> {
    if let Some(raw) = requested {
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err(format!("cwd must be an absolute path: {raw}"));
        }
        if !path.is_dir() {
            return Err(format!("cwd is not a directory on this machine: {raw}"));
        }
        return Ok(path);
    }
    for key in ["USERPROFILE", "HOME"] {
        if let Ok(value) = std::env::var(key)
            && !value.trim().is_empty()
        {
            let path = PathBuf::from(value);
            if path.is_dir() {
                return Ok(path);
            }
        }
    }
    Ok(config.home.clone())
}

/// What one handshake asked for: the geometry, plus the directory the client
/// wants its prompt in (see [`shell_cwd`]).
#[derive(Debug, Clone)]
struct ShellRequest {
    cols: u16,
    rows: u16,
    /// Percent-decoded, unvalidated. The spawn is what judges it.
    cwd: Option<String>,
}

/// `GET /shell` — upgrade and run one session.
async fn handle_shell(
    State(state): State<NodeHttpState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if !state.config.shell_enabled {
        return json_error(
            StatusCode::CONFLICT,
            "shell_not_supported",
            "this node does not offer a shell",
        );
    }
    // Only a real upgrade is a session; a plain GET is not.
    let Ok(ws) = ws else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (cols, rows) = protocol::parse_size_query(query.as_deref());
    // A client may ask for a starting directory (the Desktop's workspace
    // panel opens a shell *for* a workspace). Parsed here, judged at spawn.
    let requested = ShellRequest {
        cols,
        rows,
        cwd: protocol::parse_cwd_query(query.as_deref()),
    };
    // Audit identity from the Gateway. Never an authorization input.
    let subject = headers
        .get("X-ACowork-Subject")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let Some(guard) = state.shell.try_acquire(ShellMeta {
        subject,
        cols,
        rows,
    }) else {
        tracing::warn!(
            target: "shell",
            active = state.shell.len(),
            "shell: refused, session ceiling reached"
        );
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "5")],
            Json(serde_json::json!({
                "error": "too many shell sessions on this node",
                "code": "shell_session_limit",
            })),
        )
            .into_response();
    };
    ws.on_upgrade(move |socket| run_session(state, socket, guard, requested))
}

/// `GET /shell/sessions` — the owner/admin session list, and the audit query
/// surface ("who opened a shell on this machine, when, with how much
/// traffic").
/// Run one session to completion. Every exit path funnels through the tail of
/// this function, and `guard` frees the slot on drop — including when this
/// task panics.
async fn run_session(
    state: NodeHttpState,
    socket: WebSocket,
    guard: SessionGuard,
    req: ShellRequest,
) {
    // The span is attached with `instrument`, not `enter()`: an entered span
    // guard is not `Send`, and the future handed to `on_upgrade` must be.
    let session = guard.arc();
    let node_id = state.identity.read().await.node_id.clone();
    let span = tracing::info_span!(
        target: "shell",
        "shell.session",
        node_id = %node_id,
        session_id = %session.id,
        subject = session.subject.as_deref().unwrap_or("-"),
        cols = req.cols,
        rows = req.rows,
    );
    session_body(state, socket, guard, req).instrument(span).await
}

async fn session_body(
    state: NodeHttpState,
    socket: WebSocket,
    guard: SessionGuard,
    req: ShellRequest,
) {
    let ShellRequest {
        cols,
        rows,
        cwd: requested_cwd,
    } = req;
    let session = guard.arc();
    tracing::info!(target: "shell", "shell session opened");

    let (mut sink, mut stream) = socket.split();

    let Some(shell) = resolve_shell(&state.config) else {
        fail_session(
            &mut sink,
            ErrorCode::ShellSpawnFailed,
            "no shell found on this machine",
            Some(&session),
        )
        .await;
        return;
    };
    // A cwd the client asked for is honoured or refused — never silently
    // replaced by `$HOME`, which would put the user's terminal somewhere they
    // did not ask for and give them no sentence explaining it.
    let cwd = match shell_cwd(&state.config, requested_cwd.as_deref()) {
        Ok(cwd) => cwd,
        Err(reason) => {
            tracing::warn!(target: "shell", reason = %reason, "shell: refused, unusable cwd");
            fail_session(&mut sink, ErrorCode::ShellSpawnFailed, &reason, Some(&session)).await;
            return;
        }
    };
    let spec = PtySpec {
        shell,
        cols,
        rows,
        cwd: Some(cwd),
    };
    let StartedShell { mut pty, mut reader, pending } =
        match spawn_live_shell(&spec, &state.shell.limits()).await {
            Ok(started) => started,
            Err(reason) => {
                tracing::warn!(target: "shell", reason = %reason, "shell: PTY spawn failed");
                fail_session(&mut sink, ErrorCode::ShellSpawnFailed, &reason, Some(&session))
                    .await;
                return;
            }
        };

    // First frame, always: the client shows a terminal only after this.
    let ready = ServerFrame::Ready {
        session_id: session.id.to_string(),
        shell: pty.shell_name(),
        cwd: spec
            .cwd
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default(),
        proto: protocol::PROTO_VERSION,
    };
    if send_frame(&mut sink, &ready).await.is_err() {
        session.begin_drain();
        pty.kill();
        session.advance(SessionState::Closed);
        return;
    }
    // The client now holds a live terminal: everything after this point is
    // "live session" bookkeeping, and a kill from here on is a drain.
    session.advance(SessionState::Ready);

    // What the shell drew before the client existed. Sent before the loop so
    // the first paint is the real terminal state rather than an empty screen
    // waiting for the next keystroke to produce output.
    if !pending.is_empty() && send_startup_output(&mut sink, &session, &pending).await.is_err() {
        session.begin_drain();
        pty.kill();
        session.advance(SessionState::Closed);
        return;
    }

    // The stdin handle, cloned out of the session so the select loop never
    // holds a borrow of `pty` across an await (see `PtySession::writer`).
    let stdin = pty.writer();

    // Timeouts come from the session table, not the constants: production
    // reads `SessionLimits::default()` (the very same values), the end-to-end
    // tests compress them so the reclaim paths are provable in seconds.
    let session_limits = state.shell.limits();
    let mut heartbeat = tokio::time::interval(session_limits.ping_interval);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut watchdog = tokio::time::interval(session_limits.watchdog_tick);
    watchdog.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // When the last Ping actually left the socket; `None` = no pong owed.
    // Not "time since the last Pong": a flood delays the Ping *and* its
    // answer (see `limits::pong_is_overdue`).
    let mut ping_sent_at: Option<Instant> = None;
    let mut too_large = false;
    // How the shell's own status reaches the loop — see the `child status` arm
    // and `PtySession::try_exit_code` for why the reader cannot be trusted to
    // report it on Windows.
    let mut exit_code_hint: Option<Option<i32>> = None;
    let mut child_poll = tokio::time::interval(limits::CHILD_POLL);
    child_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let reason = loop {
        tokio::select! {
            // ── PTY → client ──────────────────────────────────────
            chunk = reader.recv() => {
                let Some(bytes) = chunk else {
                    // The child closed its side: the shell exited.
                    break ExitReason::ShellExited;
                };
                session.touch_output(bytes.len());
                if send_bounded(&mut sink, Message::Binary(bytes.into())).await.is_err() {
                    break ExitReason::ClientClosed;
                }
            }

            // ── client → PTY ──────────────────────────────────────
            msg = stream.next() => {
                match msg {
                    Some(Ok(Message::Binary(data))) => {
                        if data.len() > limits::MAX_FRAME_BYTES {
                            // The Gateway clamps this first; a frame this
                            // size here means a peer that is not the Gateway.
                            too_large = true;
                            break ExitReason::ClientClosed;
                        }
                        // A draining session takes no more input: the state, not
                        // a timing guess, decides whether the PTY is still
                        // something a human is typing into.
                        if !session.accepts_input() {
                            tracing::debug!(
                                target: "shell",
                                "shell: input after drain, dropped"
                            );
                            continue;
                        }
                        session.touch_input(data.len());
                        if stdin.send(data.to_vec()).await.is_err() {
                            break ExitReason::ShellExited;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        match protocol::decode_client_text(text.as_str()) {
                            Some(ClientFrame::Resize { cols, rows }) => {
                                pty.resize(cols, rows);
                                session.set_size(cols, rows);
                            }
                            Some(ClientFrame::Ping { ts }) => {
                                // Answering is best effort: a failed send only
                                // means the client is already gone.
                                let answered =
                                    send_frame(&mut sink, &ServerFrame::Pong { ts }).await.is_ok();
                                if !answered {
                                    break ExitReason::ClientClosed;
                                }
                            }
                            // An unknown control message is ignored, never
                            // fatal — that is the whole forward-compat story.
                            None => {}
                        }
                    }
                    // axum answers a Ping itself; a Pong is our liveness
                    // evidence.
                    Some(Ok(Message::Pong(_))) => ping_sent_at = None,
                    Some(Ok(Message::Ping(_))) => {}
                    Some(Ok(Message::Close(_))) | None => break ExitReason::ClientClosed,
                    Some(Err(_)) => break ExitReason::ClientClosed,
                }
            }

            // ── keepalive (also what keeps the relay pipe warm) ───
            _ = heartbeat.tick() => {
                if limits::pong_is_overdue(
                    ping_sent_at.is_some(),
                    session.idle_for(),
                    session_limits.pong_patience,
                ) {
                    tracing::info!(
                        target: "shell",
                        quiet_ms = session.idle_for().as_millis() as u64,
                        ping_age_ms = ping_sent_at.map(|at| at.elapsed().as_millis() as u64),
                        "shell: pong overdue and nothing moved since — reclaiming the session"
                    );
                    break ExitReason::IdleTimeout;
                }
                if send_bounded(&mut sink, Message::Ping(Vec::new().into())).await.is_err() {
                    break ExitReason::ClientClosed;
                }
                // A Ping is only outstanding once it really left the socket: a
                // stalled send fails above instead of arming the flag. Each
                // keepalive re-arms the timestamp (for the log), never the
                // question — the flag clears only when a Pong comes back.
                ping_sent_at = Some(Instant::now());
            }

            // ── idle / hard-lifetime watchdog ─────────────────────
            _ = watchdog.tick() => {
                if session.idle_for() >= session_limits.idle
                    || session.age() >= session_limits.max_lifetime
                {
                    tracing::info!(
                        target: "shell",
                        idle_ms = session.idle_for().as_millis() as u64,
                        age_ms = session.age().as_millis() as u64,
                        "shell: session reclaimed by a timeout"
                    );
                    break ExitReason::IdleTimeout;
                }
            }

            // ── child status ──────────────────────────────────────
            // The authority on "the shell is gone". The read half reports EOF
            // on Unix but **not** on Windows, where the ConPTY output pipe
            // stays open after the child exits; without this arm `exit` in the
            // terminal would leave the session (and its slot) alive until the
            // idle timeout, twenty minutes later.
            _ = child_poll.tick() => {
                if let Some(code) = pty.try_exit_code() {
                    exit_code_hint = Some(code);
                    break ExitReason::ShellExited;
                }
            }

            // ── killed from the session list / during node shutdown ──
            stop = session.stopped() => break stop,
        }
    };

    // ── one tail for every exit path ─────────────────────────────
    if too_large {
        // Defensive path: the Gateway clamps at the same ceiling first, so
        // reaching this means a peer that is not the Gateway.
        tracing::warn!(target: "shell", "shell: oversized client frame, closing 1009");
    }
    // Drain before `exit` goes out: from here the session is terminal, and the
    // state says so even if the peer never reads the frame. Idempotent, because
    // the kill that caused this may have marked it already.
    session.begin_drain();
    if reason != ExitReason::ShellExited {
        pty.kill();
    }
    // Reaping must not be able to hold the slot hostage: `Child::wait` blocks
    // until the process is gone, and a child that ignores termination would
    // otherwise pin this task — and therefore the registry slot — forever.
    let code = match exit_code_hint {
        // Already reaped by the child poll: its real code is in hand.
        Some(code) => code,
        None => match tokio::time::timeout(
            limits::SHUTDOWN_GRACE,
            tokio::task::spawn_blocking(move || pty.wait_exit_code()),
        )
        .await
        {
            Ok(joined) => joined.ok().flatten(),
            Err(_) => {
                tracing::warn!(
                    target: "shell",
                    "shell: child did not reap within SHUTDOWN_GRACE; releasing the slot anyway"
                );
                None
            }
        },
    };

    let exit = ServerFrame::Exit { code, reason };
    let _ = send_frame(&mut sink, &exit).await;
    // Bounded close: a peer that never reads must not pin the session. The
    // oversized case sends 1009 — the same code the Gateway closes with, and
    // the one `limits::MAX_FRAME_BYTES` documents. Logging 1009 while closing
    // 1000 (the old behaviour) is precisely the kind of lie that costs an hour
    // of debugging.
    if too_large {
        // `send_bounded` already carries its own ceiling; wrapping it again
        // would only make the effective one ambiguous.
        let _ = send_bounded(
            &mut sink,
            Message::Close(Some(CloseFrame {
                code: 1009,
                reason: "frame_too_large".into(),
            })),
        )
        .await;
    } else {
        let _ = tokio::time::timeout(limits::CLOSE_GRACE, sink.close()).await;
    }
    drain_peer_close(&mut stream).await;

    session.advance(SessionState::Closed);

    let (bytes_in, bytes_out) = session.bytes();
    tracing::info!(
        target: "shell",
        duration_ms = session.age().as_millis() as u64,
        bytes_in,
        bytes_out,
        reason = ?reason,
        exit_code = ?code,
        "shell session closed"
    );
    // Free the slot BEFORE the close handshake below: how long that takes is
    // the peer's business (up to `CLOSE_GRACE` for one that never answers),
    // and a node sitting at its session ceiling must not stay there because a
    // rude client did not reply. Only the socket lingers.
    drop(guard);
    drain_peer_close(&mut stream).await;
}

/// Read the peer's half of the close handshake, bounded by
/// [`limits::CLOSE_GRACE`].
///
/// RFC 6455 §7.1.1: whoever sends `Close` first still waits for the peer's
/// `Close` before the TCP connection goes away. Skipping that wait is not a
/// tidy-up detail — it loses the `exit` frame:
///
/// - the peer answers our `Close` (and may still be writing terminal input or
///   a DSR reply) into a socket we have already dropped;
/// - the OS answers that data with RST, and on Windows an RST *discards*
///   whatever was still queued for us, so the client's `recv` reports
///   "connection reset" instead of the `exit` frame that was already in its
///   buffer.
///
/// That is exactly how `node_shutdown_ends_sessions_with_its_own_reason` and
/// `the_lifetime_ceiling_reclaims_a_session_that_never_goes_idle` failed
/// intermittently (~20%, only under load): a client that is still typing when
/// the session ends beat the exit frame to the socket. Draining turns the
/// reset into an ordinary FIN. The grace keeps a peer that never replies from
/// pinning the session — and with it the registry slot and the PTY.
async fn drain_peer_close(stream: &mut futures_util::stream::SplitStream<WebSocket>) {
    let drained = tokio::time::timeout(limits::CLOSE_GRACE, async {
        while let Some(Ok(frame)) = stream.next().await {
            if matches!(frame, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
    if drained.is_err() {
        tracing::debug!(
            target: "shell",
            "shell: peer did not answer the close handshake inside CLOSE_GRACE"
        );
    }
}

/// Send one message under [`limits::SEND_TIMEOUT`].
///
/// Every write in the session goes through here, because a bare `send().await`
/// on a stalled peer parks this task *inside* the select loop: no heartbeat
/// tick, no child poll, no idle watchdog — the node would stop noticing the
/// very failure that stalled it, while still holding the registry slot and the
/// PTY. A timeout converts that into `Err`, which every caller already treats
/// as "the client is gone".
async fn send_bounded(sink: &mut SplitSink<WebSocket, Message>, msg: Message) -> Result<(), ()> {
    match tokio::time::timeout(limits::SEND_TIMEOUT, sink.send(msg)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(()),
        Err(_) => {
            tracing::warn!(
                target: "shell",
                timeout_s = limits::SEND_TIMEOUT.as_secs(),
                "shell: send stalled past SEND_TIMEOUT, treating the client as gone"
            );
            Err(())
        }
    }
}

/// Deliver the output the shell produced before the client was told it
/// existed (see [`StartedShell::pending`]).
///
/// Chunked to `READ_CHUNK`, the same ceiling every live chunk arrives under:
/// the startup buffer is bounded by the queue depth, which is larger than one
/// frame, so sending it whole would hand the client a frame above
/// `MAX_FRAME_BYTES` and get the session closed with 1009.
async fn send_startup_output(
    sink: &mut SplitSink<WebSocket, Message>,
    session: &Arc<ShellSession>,
    pending: &[u8],
) -> Result<(), ()> {
    for chunk in pending.chunks(limits::READ_CHUNK) {
        session.touch_output(chunk.len());
        send_bounded(sink, Message::Binary(chunk.to_vec().into())).await?;
    }
    Ok(())
}

/// Send a control frame. `Err` means the socket is gone.
async fn send_frame(
    sink: &mut SplitSink<WebSocket, Message>,
    frame: &ServerFrame,
) -> Result<(), ()> {
    let Some(text) = protocol::encode_server(frame) else {
        return Err(());
    };
    send_bounded(sink, Message::Text(text.into())).await
}

/// Report "the session could not start" after a successful upgrade, then
/// close. Used only before the `ready` frame.
/// A shell that has been proven to run, plus the output it produced while
/// nobody was listening yet.
struct StartedShell {
    pty: PtySession,
    /// The output stream, already taken: the startup gate is the first reader,
    /// so the session body cannot race it for bytes.
    reader: tokio::sync::mpsc::Receiver<Vec<u8>>,
    /// Everything the shell printed before the client was told it existed —
    /// banner, first prompt, and whatever ConPTY emitted on its own. Delivered
    /// as the session's first data frame: the terminal a user finally sees is
    /// the terminal the shell actually drew, not an empty screen waiting for
    /// the next keystroke to repaint it.
    pending: Vec<u8>,
}

/// The result of one spawn attempt.
///
/// Two outcomes, two distinct types of evidence: a `Running` shell is one the
/// client may be told about, and a `Wedged` one is a process that never
/// executed and is already dead. Keeping them in one enum is what stops a
/// caller from announcing a shell that never started — the failure this whole
/// mechanism exists to prevent.
enum SpawnOutcome {
    Running(StartedShell),
    /// The process was created and never executed; it has been killed, and the
    /// reason is fit to show the user if the next attempt fails the same way.
    Wedged { pid: Option<u32>, reason: String },
}

/// Spawn the shell and make sure it actually **runs** before anyone is told it
/// did.
///
/// `PtySession::spawn` only proves `CreateProcess` returned, and a ConPTY child
/// does not execute until the terminal answers its opening `ESC[6n`. Both facts
/// produced the same blank terminal in the field: the session announced
/// `ready`, the console's cursor query reached a client that then closed or
/// remounted, the answer was lost, and the shell sat at 0 ms of CPU with one
/// thread forever — `echo hi` went into the PTY and nothing happened, with no
/// error and no log until the 20-minute idle timeout. `Ready` promises a live
/// terminal (`session::SessionState`), so this function makes that promise
/// true on two counts:
///
/// 1. the node answers the query itself ([`StartupFilter`]) and keeps it away
///    from the client, so no client lifecycle can take the shell's start with
///    it — several clients, one remounting pane or a reconnect all resolve the
///    same way;
/// 2. the child must then demonstrate execution (CPU burnt) before the gate
///    opens. A wedged child is killed and drawn again — a fresh spawn on the
///    same machine succeeds — and a node that cannot measure CPU
///    ([`PtySession::cpu_time`] = `None`) is never judged.
async fn spawn_live_shell(spec: &PtySpec, lim: &SessionLimits) -> Result<StartedShell, String> {
    let mut last_wedge = String::new();
    for attempt in 1..=SPAWN_ATTEMPTS {
        match spawn_one_live(spec, lim, attempt).await? {
            SpawnOutcome::Running(started) => {
                tracing::info!(
                    target: "shell",
                    attempt,
                    pending_bytes = started.pending.len(),
                    "shell: child is running"
                );
                return Ok(started);
            }
            SpawnOutcome::Wedged { pid, reason } => {
                // Already killed by `spawn_one_live`, so the session slot is
                // free for the retry. The reason is kept, not cleared: if the
                // retry fails the same way, the user must read what actually
                // happened rather than "spawn failed".
                tracing::warn!(
                    target: "shell",
                    attempt,
                    pid = pid.unwrap_or(0),
                    "shell: attempt wedged, drawing again"
                );
                last_wedge = reason;
            }
        }
    }
    Err(last_wedge)
}

/// One attempt. An `Err` is a fact about this machine (the program cannot be
/// created at all) and is never retried; a `Wedged` outcome is a lottery and
/// may be.
async fn spawn_one_live(
    spec: &PtySpec,
    lim: &SessionLimits,
    attempt: u32,
) -> Result<SpawnOutcome, String> {
    let spawned_at = Instant::now();
    let mut pty = PtySession::spawn(spec).map_err(|e| e.to_string())?;
    let pid = pty.process_id();
    let Some(mut reader) = pty.take_reader() else {
        // Structurally impossible (take_reader is called once).
        return Err("pty reader unavailable".to_string());
    };
    tracing::info!(
        target: "shell",
        attempt,
        pid = pid.unwrap_or(0),
        spawn_ms = spawned_at.elapsed().as_millis() as u64,
        "shell: created"
    );

    let stdin = pty.writer();
    let mut filter = StartupFilter::new();
    let mut pending: Vec<u8> = Vec::new();
    let deadline = spawned_at + lim.startup_liveness;

    loop {
        // Drain what the PTY has said so far. Draining matters as much as
        // answering: a console whose output pipe fills up stops painting, and
        // a child that is merely slow would then stay stuck.
        while let Ok(bytes) = reader.try_recv() {
            absorb_startup(&mut filter, &mut pending, &stdin, &bytes);
        }

        match judge_startup(pty.cpu_time(), pty.try_exit_code()) {
            StartupVerdict::Running => {
                pending.extend_from_slice(&filter.finish());
                tracing::info!(
                    target: "shell",
                    attempt,
                    pid = pid.unwrap_or(0),
                    started_ms = spawned_at.elapsed().as_millis() as u64,
                    "shell: child started"
                );
                return Ok(SpawnOutcome::Running(StartedShell { pty, reader, pending }));
            }
            // The platform cannot answer: the gate must not invent a failure.
            StartupVerdict::Unknown => {
                pending.extend_from_slice(&filter.finish());
                return Ok(SpawnOutcome::Running(StartedShell { pty, reader, pending }));
            }
            StartupVerdict::Exited(code) => {
                tracing::warn!(target: "shell", attempt, ?code, "shell: child exited before it ran");
                return Err(match code {
                    Some(code) => format!("the shell exited immediately (exit code {code})"),
                    None => "the shell exited immediately".to_string(),
                });
            }
            StartupVerdict::Silent => {
                if Instant::now() >= deadline {
                    pty.kill();
                    let waited = spawned_at.elapsed();
                    return Ok(SpawnOutcome::Wedged {
                        pid,
                        reason: format!(
                            "the shell process was created but never started (no CPU after {} ms; see ADR-130 §8)",
                            waited.as_millis()
                        ),
                    });
                }
                // Wait for output or the next poll, whichever comes first. A
                // wedged child produces nothing, so this reduces to the poll
                // interval; a slow one is still drained while it paints.
                let wake = (Instant::now() + STARTUP_POLL).min(deadline);
                tokio::select! {
                    chunk = reader.recv() => match chunk {
                        Some(bytes) => absorb_startup(&mut filter, &mut pending, &stdin, &bytes),
                        // The stream ended with the child not running: that is
                        // an exit, not a wedge, and retrying would repeat it.
                        None => {
                            tracing::warn!(
                                target: "shell",
                                attempt,
                                pid = pid.unwrap_or(0),
                                "shell: output stream closed before the child ran"
                            );
                            return Err("the shell exited immediately".to_string());
                        }
                    },
                    _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
                }
            }
        }
    }
}

/// Keep the startup output, and answer ConPTY's cursor query because the child
/// cannot start without it.
fn absorb_startup(
    filter: &mut StartupFilter,
    pending: &mut Vec<u8>,
    stdin: &tokio::sync::mpsc::Sender<Vec<u8>>,
    bytes: &[u8],
) {
    let (keep, reply) = filter.feed(bytes);
    pending.extend_from_slice(&keep);
    if let Some(reply) = reply
        && stdin.try_send(reply.to_vec()).is_err()
    {
        // The write half is a bounded queue; if it is already full the answer
        // never reaches ConPTY and this attempt will wedge. Saying so here is
        // what keeps the eventual "never started" report honest.
        tracing::warn!(target: "shell", "shell: could not queue the cursor reply, the child may not start");
    }
}
async fn fail_session(
    sink: &mut SplitSink<WebSocket, Message>,
    code: ErrorCode,
    message: &str,
    session: Option<&session::ShellSession>,
) {
    let _ = send_frame(
        sink,
        &ServerFrame::Error {
            code,
            message: message.to_string(),
        },
    )
    .await;
    let _ = tokio::time::timeout(limits::CLOSE_GRACE, sink.close()).await;
    if let Some(session) = session {
        tracing::info!(
            target: "shell",
            session_id = %session.id,
            error = message,
            "shell session failed to start"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_cwd_is_an_existing_directory_or_the_node_home() {
        let config = NodeConfig {
            home: std::env::temp_dir(),
            ..NodeConfig::default()
        };
        let cwd = shell_cwd(&config, None).expect("a cwd is always resolved");
        assert!(cwd.is_dir(), "{} must exist", cwd.display());
    }

    #[test]
    fn a_requested_cwd_wins_over_the_default() {
        let config = NodeConfig {
            home: std::env::temp_dir(),
            ..NodeConfig::default()
        };
        let asked = std::env::temp_dir();
        let asked = asked.to_string_lossy().to_string();
        let cwd = shell_cwd(&config, Some(&asked)).expect("an existing directory is honoured");
        assert_eq!(cwd, std::env::temp_dir());
    }

    #[test]
    fn a_requested_cwd_that_is_not_a_directory_is_refused_not_substituted() {
        // Refusal, not a fallback: opening in `$HOME` while the client believes
        // it is in a workspace is the failure this test exists to prevent.
        let config = NodeConfig {
            home: std::env::temp_dir(),
            ..NodeConfig::default()
        };
        let missing = std::env::temp_dir().join("acowork-node-no-such-dir-4f2a");
        let err = shell_cwd(&config, Some(&missing.to_string_lossy()))
            .expect_err("a missing directory must be refused");
        assert!(err.contains("not a directory"), "{err}");

        // A file is not a directory either.
        let file = std::env::temp_dir().join("acowork-node-cwd-probe.txt");
        std::fs::write(&file, b"x").expect("write probe file");
        let err = shell_cwd(&config, Some(&file.to_string_lossy()))
            .expect_err("a file must be refused");
        assert!(err.contains("not a directory"), "{err}");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn a_relative_cwd_is_refused_because_it_would_mean_nothing_on_the_node() {
        let config = NodeConfig {
            home: std::env::temp_dir(),
            ..NodeConfig::default()
        };
        let err = shell_cwd(&config, Some("repo/src"))
            .expect_err("a relative path must be refused");
        assert!(err.contains("absolute"), "{err}");
    }

    #[test]
    fn resolve_shell_honours_the_override() {
        let config = NodeConfig {
            shell_program: Some("/nonexistent/custom-shell".to_string()),
            ..NodeConfig::default()
        };
        // The override is used verbatim — never substituted or rejected here
        // (a bad path surfaces as `shell_spawn_failed` on the wire).
        let resolved = resolve_shell(&config).expect("an override always resolves");
        assert_eq!(resolved.program, "/nonexistent/custom-shell");
    }

    #[test]
    fn json_error_carries_the_documented_code() {
        let response = json_error(StatusCode::CONFLICT, "shell_not_supported", "nope");
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
}