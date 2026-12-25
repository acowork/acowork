//! The shell channel, end to end over a real socket (ADR-130 §13 "Node" rows).
//!
//! Everything below the assertions is the production path: the node's own
//! `router()`, its `proxy::authorize` gate, a real PTY process and
//! TCP loopback. Nothing is stubbed, which is the point — the unit tests above
//! prove each layer in isolation, and this one proves they are wired together:
//! an upgrade becomes a PTY, bytes survive both directions, `resize` does not
//! disturb the session, `DELETE` ends it with the documented `exit`, and the
//! auth gate rejects a stranger *before* a process is ever spawned.
//!
//! It lives in the crate (not `tests/`) because building `NodeHttpState` needs
//! crate-internal test helpers; it still crosses a real socket, so it fails if
//! routing, auth, framing or the PTY bridge regress.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use axum::http;
use crate::model::config::NodeConfig;
use crate::model::identity::{EnrollmentState, NodeIdentity};
use crate::state::{NodeState};
use crate::adapter::http::state::{LspRelayControl, NodeHttpState};

pub(super) const TOKEN: &str = "e2e-node-token";

fn state(home: &Path, max_sessions: usize) -> NodeHttpState {
    NodeHttpState {
        node: std::sync::Arc::new(NodeState::new(4)),
        config: NodeConfig {
            home: home.to_path_buf(),
            shell_enabled: true,
            shell_program: None,
            ..NodeConfig::default()
        },
        identity: std::sync::Arc::new(tokio::sync::RwLock::new(NodeIdentity {
            node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
            node_name: "e2e-node".to_string(),
            node_token: Some(TOKEN.to_string()),
            gateway_addr: None,
            enrollment: EnrollmentState::Enrolled,
            created_at: chrono::Utc::now(),
            enrolled_at: None,
            device_seed: None,
            gateway_id: None,
        })),
        lsp: crate::middleware::domain::lsp_registry::for_tests(home, None),
        lsp_relay: LspRelayControl::detached("127.0.0.1", 1),
        shell: std::sync::Arc::new(session::ShellRegistry::new(max_sessions)),
        gateway_link: None,
    }
}

/// A ready-made state for the sibling test modules: real config, enrolled
/// identity, full session ceiling. Callers that care about the ceiling or the
/// timeouts overwrite `state.shell` before serving.
pub(super) fn state_for_test(home: &Path) -> NodeHttpState {
    state(home, limits::MAX_SESSIONS_PER_NODE)
}

/// Serve the shell router on an ephemeral port; returns its address.
pub(super) async fn serve(state: NodeHttpState) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router(state)).await.unwrap();
    });
    addr
}

pub(super) type Ws = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;

pub(super) async fn connect(addr: SocketAddr, token: Option<&str>, query: &str) -> Ws {
    let url = format!("ws://{addr}/shell{query}");
    let mut req = url.into_client_request().unwrap();
    if let Some(token) = token {
        req.headers_mut().insert("X-ACowork-Node-Token", token.parse().unwrap());
    }
    let (ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    ws
}

/// ConPTY opens a session by asking the *terminal* for its cursor position
/// (DSR, `ESC[6n`) and waits for the answer before painting anything. xterm.js
/// answers it, so the Desktop works; a bare test client must answer too or the
/// shell never gets a screen. This is also why the marker below proves the PTY
/// bridge and not merely a socket: without a reply there is nothing to read.
const DSR_QUERY: &str = "\u{1b}[6n";

pub(super) async fn answer_dsr(ws: &mut Ws, chunk: &str) {
    if chunk.contains(DSR_QUERY) {
        let _ = ws.send(Message::Binary(b"\x1b[1;1R".to_vec().into())).await;
    }
}

/// Wait until the shell is ready for input.
///
/// On Windows, ConPTY asks the terminal for its cursor position (DSR) before
/// it paints or reads anything, and **input sent before the answer is
/// dropped** — a test that types immediately after `ready` loses the command
/// and then waits forever for output that was never produced. A real client
/// answers while the user is still reading the window; a test has to do it
/// explicitly. On Unix this settles in one quiet tick.
pub(super) async fn settle(ws: &mut Ws) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(250), ws.next()).await {
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                let chunk = String::from_utf8_lossy(&bytes).to_string();
                let asked = chunk.contains(DSR_QUERY);
                answer_dsr(ws, &chunk).await;
                if asked {
                    // Give the shell the tick it needs to process the answer
                    // and print its prompt before the caller types.
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    return;
                }
            }
            // Anything else (a text frame, ping, close) or a quiet 250 ms:
            // nothing left to settle.
            _ => return,
        }
    }
}

/// Assert the registry slot came back, within a bounded wait.
///
/// The server sends `exit` BEFORE it closes the socket and drops its
/// `SessionGuard` (see the tail of `shell::session_body`), so "the client
/// saw exit" does not mean "the table is empty already" — the close
/// handshake (`limits::CLOSE_GRACE`) and the log line sit in between.
/// Asserting emptiness synchronously is a race that a loaded runner wins;
/// the property these tests actually own is that the slot is released
/// **on its own**, which is what this waits for.
///
/// The budget is the production close grace plus scheduler slack, so it
/// can never be shorter than the path it is waiting on.
pub(super) async fn assert_slot_released(state: &NodeHttpState) {
    let budget = super::limits::CLOSE_GRACE + Duration::from_secs(7);
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        let held = state.shell.len();
        if held == 0 {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("the shell slot was never released ({held} still held after {budget:?})");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Next control frame (text), decoded. Binary frames are skipped: the caller
/// that cares about output accumulates it separately.
pub(super) async fn next_control(ws: &mut Ws, budget: Duration) -> Value {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("no control frame before the deadline")
            .expect("socket closed")
            .expect("socket error");
        match msg {
            Message::Text(text) => {
                return serde_json::from_str(text.as_str()).expect("control frames are JSON")
            }
            Message::Binary(bytes) => {
                answer_dsr(ws, &String::from_utf8_lossy(&bytes)).await;
            }
            _ => {}
        }
    }
}

/// Read output until `needle` appears (the shell echoes the command, so the
/// marker proves the round trip through the PTY, not merely the socket).
pub(super) async fn read_until(ws: &mut Ws, needle: &str, budget: Duration) -> String {
    let mut seen = String::new();
    let deadline = tokio::time::Instant::now() + budget;
    while !seen.contains(needle) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap_or_else(|_| panic!("never saw {needle:?}; got {seen:?}"))
            .expect("socket closed")
            .expect("socket error");
        match msg {
            Message::Binary(bytes) => {
                let chunk = String::from_utf8_lossy(&bytes).to_string();
                answer_dsr(ws, &chunk).await;
                seen.push_str(&chunk);
            }
            Message::Text(text) => seen.push_str(text.as_str()),
            Message::Close(_) => break,
            _ => {}
        }
    }
    seen
}

pub(super) async fn echo_line(ws: &mut Ws, marker: &str) -> String {
    ws.send(Message::Binary(
        format!("echo {marker}\r\n").into_bytes().into(),
    ))
        .await
        .unwrap();
    read_until(ws, marker, Duration::from_secs(20)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_shell_round_trips_over_the_node_socket() {
    let home = tempfile::tempdir().unwrap();
    let st = state(home.path(), limits::MAX_SESSIONS_PER_NODE);
    let addr = serve(st.clone()).await;

    let mut ws = connect(addr, Some(TOKEN), "?cols=100&rows=30").await;

    // 1. The first frame is always `ready`, and it names the shell it spawned.
    let ready = next_control(&mut ws, Duration::from_secs(20)).await;
    assert_eq!(ready["t"], "ready", "got {ready}");
    assert_eq!(ready["proto"], 1);
    assert!(!ready["shell"].as_str().unwrap_or_default().is_empty());
    let session_id = ready["session_id"].as_str().unwrap().to_string();

    // 2. Bytes go down to the PTY and come back.
    let out = echo_line(&mut ws, "acowork-e2e-marker").await;
    assert!(out.contains("acowork-e2e-marker"), "output: {out:?}");

    // 3. A resize is a control frame, not a teardown: the session survives it.
    ws.send(Message::Text(
        serde_json::json!({ "t": "resize", "cols": 120, "rows": 40 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let out = echo_line(&mut ws, "after-resize").await;
    assert!(out.contains("after-resize"), "output after resize: {out:?}");

    // 4. The session list is the audit surface, and it shows this session.
    let listed: Value = reqwest::Client::new()
        .get(format!("http://{addr}/shell/sessions"))
        .header("X-ACowork-Node-Token", TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1, "got {listed}");
    assert_eq!(listed[0]["session_id"], session_id);
    assert_eq!(listed[0]["cols"], 120, "resize reached the session view");
    assert!(listed[0]["bytes_out"].as_u64().unwrap() > 0);

    // 5. `DELETE` ends it with the documented reason, not a bare close.
    let status = reqwest::Client::new()
        .delete(format!("http://{addr}/shell/sessions/{session_id}"))
        .header("X-ACowork-Node-Token", TOKEN)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, reqwest::StatusCode::OK);
    let exit = next_control(&mut ws, Duration::from_secs(20)).await;
    assert_eq!(exit["t"], "exit", "got {exit}");
    assert_eq!(exit["reason"], "killed");

    // 6. The slot was released (RAII), so the table is empty again. Waited
    //    for, not asserted synchronously: `exit` goes out BEFORE the guard
    //    drops (the RFC 6455 close handshake sits in between), so "the client
    //    saw exit" has never implied "the table is already empty".
    assert_slot_released(&st).await;
    let listed: Value = reqwest::Client::new()
        .get(format!("http://{addr}/shell/sessions"))
        .header("X-ACowork-Node-Token", TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 0, "got {listed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_never_reaches_a_pty() {
    let home = tempfile::tempdir().unwrap();
    let addr = serve(state(home.path(), limits::MAX_SESSIONS_PER_NODE)).await;

    let url = format!("ws://{addr}/shell");
    let err = tokio_tungstenite::connect_async(url.into_client_request().unwrap())
        .await
        .expect_err("an unauthenticated upgrade must be refused");
    let status = match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => Some(resp.status()),
        _ => None,
    };
    assert_eq!(status, Some(http::StatusCode::FORBIDDEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_session_ceiling_is_the_registry_s() {
    let home = tempfile::tempdir().unwrap();
    // One slot: the second upgrade is refused while the first is live.
    let addr = serve(state(home.path(), 1)).await;

    let mut first = connect(addr, Some(TOKEN), "").await;
    let ready = next_control(&mut first, Duration::from_secs(20)).await;
    assert_eq!(ready["t"], "ready");

    let url = format!("ws://{addr}/shell");
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert("X-ACowork-Node-Token", TOKEN.parse().unwrap());
    let err = tokio_tungstenite::connect_async(req)
        .await
        .expect_err("the ceiling must hold");
    let status = match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => Some(resp.status()),
        _ => None,
    };
    assert_eq!(status, Some(http::StatusCode::TOO_MANY_REQUESTS));

    // Releasing the first session frees the slot again.
    first.close(None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut second = connect(addr, Some(TOKEN), "").await;
    let ready = next_control(&mut second, Duration::from_secs(20)).await;
    assert_eq!(ready["t"], "ready");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_node_serves_no_shell_at_all() {
    let home = tempfile::tempdir().unwrap();
    let mut st = state(home.path(), limits::MAX_SESSIONS_PER_NODE);
    st.config.shell_enabled = false;
    st.shell = session::ShellRegistry::disabled_shared();
    let addr = serve(st).await;

    // The HTTP faces answer 409 `shell_not_supported` (the capability is not
    // advertised either — `build_node_info` reads the same field).
    let resp = reqwest::Client::new()
        .get(format!("http://{addr}/shell/sessions"))
        .header("X-ACowork-Node-Token", TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::CONFLICT);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["code"], "shell_not_supported");

    // The upgrade fails the same way rather than opening a PTY.
    let url = format!("ws://{addr}/shell");
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert("X-ACowork-Node-Token", TOKEN.parse().unwrap());
    let err = tokio_tungstenite::connect_async(req)
        .await
        .expect_err("a disabled node must not upgrade");
    let status = match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => Some(resp.status()),
        _ => None,
    };
    assert_eq!(status, Some(http::StatusCode::CONFLICT));
}