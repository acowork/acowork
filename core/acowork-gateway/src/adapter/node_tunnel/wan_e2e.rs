//! ADR-134 P1 acceptance tests for the outbound-only Node data plane.
//!
//! Covers the real `/node-tunnel` mount end to end:
//! - Hello/Challenge/Proof → Ok, then HTTP over the tunnel (agents list,
//!   workspace file R/W) with connection reuse
//! - shell WS upgrade on a tunnel stream
//! - stream direction by tag: Node-opened MQTT reaches the broker,
//!   Node-opened Gateway HTTP reaches the main HTTP listener, and a
//!   Node-opened HTTP stream is refused
//! - pin mismatch and bad proof are both `Rejected`
//! - session supersede: the new epoch wins, the old one cannot tear it down
//! - soak: 50 requests share one pooled stream and are counted in the totals
//! - fault injection: a session torn down mid-request fails that request fast,
//!   a dead transport reaps its session, and a full table refuses the upgrade
//!
//! Rows that need only routing (which path a node takes) are unit tests in
//! `routing.rs`.

#![cfg(test)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade};
use axum::response::IntoResponse;
use axum::routing::get;
use ed25519_dalek::SigningKey;
use futures_util::io::{AsyncReadExt as _, AsyncWriteExt as _};
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::compat::{FuturesAsyncReadCompatExt as _, TokioAsyncReadCompatExt as _};

use acowork_core::node_tunnel::proto::{
    ControlFrame, PROTO_VERSION, REASON_BAD_PROOF, REASON_CREDENTIAL_REQUIRED,
    REASON_INVALID_CREDENTIAL, REASON_PUBKEY_MISMATCH, encode_pubkey, generate_device_seed,
    read_control_frame_known, sign_nonce, write_control_frame,
};
use acowork_core::relay::driver::{copy_bidirectional, spawn_driver};
use acowork_core::relay::ws_stream::WsByteStream;
use acowork_core::relay::{
    PIPE_IDLE_TIMEOUT, STREAM_TAG_GATEWAY_HTTP, STREAM_TAG_HTTP, STREAM_TAG_MQTT,
};

use super::accept::{
    NODE_TUNNEL_PATH, NodeTunnelAcceptState, dispatch_inbound, mount_node_tunnel_route,
};
use super::http_proxy::proxy_http_via_tunnel;
use super::registry::NodeTunnelRegistry;
use super::stats::{TunnelCounters, TunnelStats};
use crate::adapter::node_tunnel::NodeTunnelPinStore;

const NODE_ID: &str = "0f1e2d3c-4b5a-4678-9abc-def012345678";

/// Long-lived node token seeded into every test Gateway's `node_tokens.json`
/// for [`NODE_ID`]; every happy-path Hello presents it as its credential.
const TEST_NODE_TOKEN: &str = "test-node-token-0123456789abcdef";

fn duplex_pair() -> (
    tokio_util::compat::Compat<tokio::io::DuplexStream>,
    tokio_util::compat::Compat<tokio::io::DuplexStream>,
) {
    let (a, b) = tokio::io::duplex(64 * 1024);
    (a.compat(), b.compat())
}

/// Stand-in for Node `:19900` — agents list, workspace file, shell echo.
async fn spawn_fake_node_proxy() -> SocketAddr {
    use std::sync::Mutex;
    let file_body: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(b"hello-workspace".to_vec()));
    let file_get = file_body.clone();
    let file_put = file_body.clone();

    async fn agents() -> impl IntoResponse {
        axum::Json(serde_json::json!([{ "id": "agent-1", "online": true }]))
    }
    async fn shell(ws: WebSocketUpgrade) -> impl IntoResponse {
        ws.on_upgrade(echo_shell)
    }
    async fn echo_shell(mut socket: WebSocket) {
        while let Some(Ok(msg)) = socket.next().await {
            // The echo is the only thing that can end this socket, so both
            // payload kinds reduce to "forward it, stop if the peer is gone".
            let echoed = match msg {
                AxumMessage::Text(t) => socket.send(AxumMessage::Text(t)).await.is_ok(),
                AxumMessage::Binary(b) => socket.send(AxumMessage::Binary(b)).await.is_ok(),
                AxumMessage::Close(_) => false,
                _ => true,
            };
            if !echoed {
                break;
            }
        }
    }

    // Longer than `RESPONSE_HEADER_TIMEOUT`: a request that reaches `/slow`
    // can only end by the tunnel failing, never by the Node answering — which
    // is what makes "failed fast" provable.
    async fn slow() -> impl IntoResponse {
        tokio::time::sleep(Duration::from_secs(120)).await;
        StatusOk
    }

    let app = Router::new()
        .route("/agents", get(agents))
        .route("/slow", get(slow))
        .route(
            "/workspace/file",
            get(move || {
                let body = file_get.lock().unwrap().clone();
                async move { axum::body::Bytes::from(body) }
            })
            .put(move |body: axum::body::Bytes| {
                let file_put = file_put.clone();
                async move {
                    *file_put.lock().unwrap() = body.to_vec();
                    StatusOk
                }
            }),
        )
        .route("/shell", get(shell));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

struct StatusOk;
impl IntoResponse for StatusOk {
    fn into_response(self) -> axum::response::Response {
        axum::http::StatusCode::NO_CONTENT.into_response()
    }
}

/// Duplex harness (no HTTP surface): Gateway side carries tagged streams to a
/// fake node proxy, Node side is the test's own yamux Client.
struct DuplexTunnel {
    registry: Arc<NodeTunnelRegistry>,
    /// How many HTTP streams the Node side has accepted — the pool's proof.
    http_streams: Arc<AtomicUsize>,
}

async fn open_duplex_tunnel(node_addr: SocketAddr) -> DuplexTunnel {
    let (gw_io, node_io) = duplex_pair();
    let (gw_handle, _gw_inbound, gw_task) =
        spawn_driver(gw_io, yamux::Config::default(), yamux::Mode::Server, 8);
    let (_node_handle, mut node_inbound, node_task) =
        spawn_driver(node_io, yamux::Config::default(), yamux::Mode::Client, 8);

    let http_streams = Arc::new(AtomicUsize::new(0));
    let counter = http_streams.clone();
    let inbound_task = tokio::spawn(async move {
        while let Some(mut stream) = node_inbound.recv().await {
            let mut tag = [0u8; 1];
            if stream.read_exact(&mut tag).await.is_err() {
                continue;
            }
            if tag[0] != STREAM_TAG_HTTP {
                let _ = stream.close().await;
                continue;
            }
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                if let Ok(tcp) = TcpStream::connect(node_addr).await {
                    let mut tcp = tcp.compat();
                    let _ = copy_bidirectional(&mut stream, &mut tcp, PIPE_IDLE_TIMEOUT).await;
                }
            });
        }
    });

    let registry = Arc::new(NodeTunnelRegistry::new());
    let epoch = registry.next_epoch();
    registry.insert(
        NODE_ID.to_string(),
        epoch,
        gw_handle,
        vec![gw_task, node_task, inbound_task],
    );
    DuplexTunnel {
        registry,
        http_streams,
    }
}

#[tokio::test]
async fn wan_tunnel_agents_workspace_file_and_shell_ws() {
    let node_addr = spawn_fake_node_proxy().await;
    let tunnel = open_duplex_tunnel(node_addr).await;
    let registry = &tunnel.registry;

    // ── HTTP: GET /agents ─────────────────────────────────────────────
    let resp = proxy_http_via_tunnel(
        registry,
        NODE_ID,
        &reqwest::Method::GET,
        "/agents",
        &axum::http::HeaderMap::new(),
        None,
    )
    .await
    .expect("tunnel HTTP /agents");
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json[0]["id"], "agent-1");

    // ── workspace file R/W, reusing the same tunnel stream ────────────
    let read = proxy_http_via_tunnel(
        registry,
        NODE_ID,
        &reqwest::Method::GET,
        "/workspace/file",
        &axum::http::HeaderMap::new(),
        None,
    )
    .await
    .expect("tunnel GET workspace file");
    assert_eq!(read.status(), axum::http::StatusCode::OK);
    let read_body = axum::body::to_bytes(read.into_body(), 64 * 1024)
        .await
        .unwrap();
    assert_eq!(&read_body[..], b"hello-workspace");
    assert_eq!(
        tunnel.http_streams.load(Ordering::SeqCst),
        1,
        "a keep-alive connection must be reused, not re-opened per request"
    );

    let write = proxy_http_via_tunnel(
        registry,
        NODE_ID,
        &reqwest::Method::PUT,
        "/workspace/file",
        &axum::http::HeaderMap::new(),
        Some(b"updated-via-tunnel"),
    )
    .await
    .expect("tunnel PUT workspace file");
    assert_eq!(write.status(), axum::http::StatusCode::NO_CONTENT);
    // Drain the body: an unread body means the HTTP/1.1 connection still has
    // bytes outstanding, so the pool must close it rather than reuse it.
    let _ = axum::body::to_bytes(write.into_body(), 64 * 1024)
        .await
        .expect("204 has an empty body");

    let read2 = proxy_http_via_tunnel(
        registry,
        NODE_ID,
        &reqwest::Method::GET,
        "/workspace/file",
        &axum::http::HeaderMap::new(),
        None,
    )
    .await
    .unwrap();
    let read2_body = axum::body::to_bytes(read2.into_body(), 64 * 1024)
        .await
        .unwrap();
    assert_eq!(&read2_body[..], b"updated-via-tunnel");
    assert_eq!(
        tunnel.http_streams.load(Ordering::SeqCst),
        1,
        "three requests, one tunnel stream"
    );

    // ── shell WS Upgrade ──────────────────────────────────────────────
    let stream = registry
        .open_stream(NODE_ID, STREAM_TAG_HTTP)
        .await
        .expect("open shell stream");
    let request = tokio_tungstenite::tungstenite::handshake::client::Request::builder()
        .uri("ws://127.0.0.1/shell")
        .header("Host", "127.0.0.1")
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header(
            "Sec-WebSocket-Key",
            tokio_tungstenite::tungstenite::handshake::client::generate_key(),
        )
        .body(())
        .unwrap();
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::client_async(request, stream.compat()),
    )
    .await
    .expect("shell WS handshake within 5s")
    .expect("shell WS upgrade ok");

    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        "ping-from-gateway".into(),
    ))
    .await
    .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("echo within 5s")
        .expect("stream open")
        .expect("ws read ok");
    match reply {
        tokio_tungstenite::tungstenite::Message::Text(t) => {
            assert_eq!(t.as_str(), "ping-from-gateway");
        }
        other => panic!("expected text echo, got {other:?}"),
    }

    registry.remove(NODE_ID);
}

/// Stats handle for a test that drives `dispatch_inbound` without a session.
fn test_stats() -> TunnelStats {
    TunnelStats::new(
        Arc::new(TunnelCounters::default()),
        Arc::new(TunnelCounters::default()),
    )
}

/// Stand-in for the Gateway's main MQTT broker: echoes every byte.
async fn spawn_echo_broker() -> SocketAddr {
    let broker = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = broker.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = broker.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 64];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 || sock.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

/// Node-opened MQTT stream reaches the Gateway's main broker — driven through
/// the production [`dispatch_inbound`], not a copy of it.
///
/// Two successive streams are bridged: a Node MQTT reconnect is "open one
/// more stream", so an implementation that only ever serves the first stream
/// fails here.
#[tokio::test]
async fn node_opened_mqtt_stream_bridges_to_the_broker() {
    let broker_addr = spawn_echo_broker().await;
    let gateway_http_addr = spawn_echo_broker().await;

    let (gw_io, node_io) = duplex_pair();
    let (gw_handle, gw_inbound, gw_task) =
        spawn_driver(gw_io, yamux::Config::default(), yamux::Mode::Server, 8);
    let (node_handle, _node_inbound, node_task) =
        spawn_driver(node_io, yamux::Config::default(), yamux::Mode::Client, 8);

    let dispatch = tokio::spawn(dispatch_inbound(
        gw_inbound,
        broker_addr,
        gateway_http_addr,
        NODE_ID.to_string(),
        test_stats(),
    ));

    for round in 1..=2 {
        let mut stream = node_handle
            .open_stream(Some(STREAM_TAG_MQTT))
            .await
            .unwrap();
        stream.write_all(b"connect").await.unwrap();
        stream.flush().await.unwrap();
        let mut buf = [0u8; 7];
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut buf))
            .await
            .unwrap_or_else(|_| panic!("broker echo within 5s (stream #{round})"))
            .expect("echo read");
        assert_eq!(&buf, b"connect", "stream #{round} reached the broker");
    }

    gw_handle_open_is_unused(&gw_handle);
    gw_task.abort();
    node_task.abort();
    dispatch.abort();
}

/// A Node is not allowed to open the Gateway-opened direction.
#[tokio::test]
async fn node_opened_http_stream_is_refused() {
    let broker_addr = spawn_echo_broker().await;
    let gateway_http_addr = spawn_echo_broker().await;

    let (gw_io, node_io) = duplex_pair();
    let (gw_handle, gw_inbound, gw_task) =
        spawn_driver(gw_io, yamux::Config::default(), yamux::Mode::Server, 8);
    let (node_handle, _node_inbound, node_task) =
        spawn_driver(node_io, yamux::Config::default(), yamux::Mode::Client, 8);

    let dispatch = tokio::spawn(dispatch_inbound(
        gw_inbound,
        broker_addr,
        gateway_http_addr,
        NODE_ID.to_string(),
        test_stats(),
    ));

    let mut stream = node_handle
        .open_stream(Some(STREAM_TAG_HTTP))
        .await
        .unwrap();
    // The Gateway closes it: a read returns EOF (or an explicit reset).
    let mut buf = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
        .await
        .expect("refusal within 5s");
    assert!(
        matches!(read, Ok(0) | Err(_)),
        "a Node-opened HTTP stream must be closed, got {read:?}"
    );

    gw_handle_open_is_unused(&gw_handle);
    gw_task.abort();
    node_task.abort();
    dispatch.abort();
}

/// Node-opened Gateway-HTTP stream reaches the Gateway's main HTTP listener —
/// driven through the production [`dispatch_inbound`], not a copy of it.
///
/// Each tunnel-mode Runtime callback opens its own local bridge connection,
/// so successive streams are bridged and counted independently.
#[tokio::test]
async fn node_opened_gateway_http_stream_bridges_to_the_gateway_http_listener() {
    let broker_addr = spawn_echo_broker().await;
    let gateway_http_addr = spawn_echo_broker().await;
    let stats = test_stats();

    let (gw_io, node_io) = duplex_pair();
    let (gw_handle, gw_inbound, gw_task) =
        spawn_driver(gw_io, yamux::Config::default(), yamux::Mode::Server, 8);
    let (node_handle, _node_inbound, node_task) =
        spawn_driver(node_io, yamux::Config::default(), yamux::Mode::Client, 8);

    let dispatch = tokio::spawn(dispatch_inbound(
        gw_inbound,
        broker_addr,
        gateway_http_addr,
        NODE_ID.to_string(),
        stats.clone(),
    ));

    let request = b"GET /api/bootstrap HTTP/1.1\r\n\r\n";
    for round in 1..=2 {
        let mut stream = node_handle
            .open_stream(Some(STREAM_TAG_GATEWAY_HTTP))
            .await
            .unwrap();
        stream.write_all(request).await.unwrap();
        stream.flush().await.unwrap();
        let mut buf = vec![0u8; request.len()];
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut buf))
            .await
            .unwrap_or_else(|_| panic!("Gateway HTTP echo within 5s (stream #{round})"))
            .expect("echo read");
        assert_eq!(
            buf.as_slice(),
            request.as_slice(),
            "stream #{round} reached the Gateway HTTP listener"
        );
    }
    assert_eq!(
        stats.snapshot().gateway_http_bridges_opened,
        2,
        "every Node-opened Gateway-HTTP stream is counted"
    );

    gw_handle_open_is_unused(&gw_handle);
    gw_task.abort();
    node_task.abort();
    dispatch.abort();
}

fn gw_handle_open_is_unused(_h: &acowork_core::relay::driver::YamuxDriverHandle) {}

/// Real `/node-tunnel` WS mount: pin mismatch → Rejected on the control stream.
#[tokio::test]
async fn node_tunnel_ws_rejects_pin_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let seed_a = generate_device_seed();
    let sk_a = SigningKey::from_bytes(&seed_a);
    pins.tofu_pin(NODE_ID, &encode_pubkey(&sk_a.verifying_key()))
        .unwrap();

    let (addr, _registry, _mqtt) = spawn_accept_node(pins, None).await;

    // Dial with a *different* key than the pin.
    let seed_b = generate_device_seed();
    let sk_b = SigningKey::from_bytes(&seed_b);
    let url = format!("ws://{addr}{NODE_TUNNEL_PATH}");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let io = WsByteStream::tungstenite(ws);
    let (handle, _inbound, _task) =
        spawn_driver(io, yamux::Config::default(), yamux::Mode::Client, 8);
    let mut control = handle.open_stream(None).await.unwrap();
    write_control_frame(
        &mut control,
        &ControlFrame::Hello {
            node_id: NODE_ID.into(),
            pubkey: encode_pubkey(&sk_b.verifying_key()),
            proto: PROTO_VERSION,
            caps: vec![],
            credential: Some(TEST_NODE_TOKEN.into()),
        },
    )
    .await
    .unwrap();

    let frame = tokio::time::timeout(
        Duration::from_secs(5),
        read_control_frame_known(&mut control),
    )
    .await
    .expect("Rejected within 5s")
    .expect("frame ok");
    match frame {
        ControlFrame::Rejected { reason } => assert_eq!(reason, REASON_PUBKEY_MISMATCH),
        other => panic!("expected Rejected, got {other:?}"),
    }
}

/// Real `/node-tunnel` WS mount: a Hello without a credential is rejected
/// before any TOFU pin is written — an unauthenticated caller cannot squat
/// a `node_id`'s pin or hold a tunnel slot.
#[tokio::test]
async fn node_tunnel_ws_rejects_missing_credential() {
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let (addr, registry, _mqtt) = spawn_accept_node(pins.clone(), None).await;

    let seed = generate_device_seed();
    let sk = SigningKey::from_bytes(&seed);
    let url = format!("ws://{addr}{NODE_TUNNEL_PATH}");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let io = WsByteStream::tungstenite(ws);
    let (handle, _inbound, _task) =
        spawn_driver(io, yamux::Config::default(), yamux::Mode::Client, 8);
    let mut control = handle.open_stream(None).await.unwrap();
    write_control_frame(
        &mut control,
        &ControlFrame::Hello {
            node_id: NODE_ID.into(),
            pubkey: encode_pubkey(&sk.verifying_key()),
            proto: PROTO_VERSION,
            caps: vec![],
            credential: None,
        },
    )
    .await
    .unwrap();

    let frame = tokio::time::timeout(
        Duration::from_secs(5),
        read_control_frame_known(&mut control),
    )
    .await
    .expect("Rejected within 5s")
    .expect("frame ok");
    match frame {
        ControlFrame::Rejected { reason } => assert_eq!(reason, REASON_CREDENTIAL_REQUIRED),
        other => panic!("expected Rejected, got {other:?}"),
    }
    assert!(
        pins.get(NODE_ID).is_none(),
        "no TOFU pin may be written for an unauthenticated Hello"
    );
    assert!(registry.is_empty(), "no tunnel session may be created");
}

/// Real `/node-tunnel` WS mount: a Hello carrying the wrong credential is
/// rejected before any TOFU pin is written.
#[tokio::test]
async fn node_tunnel_ws_rejects_wrong_credential() {
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let (addr, registry, _mqtt) = spawn_accept_node(pins.clone(), None).await;

    let seed = generate_device_seed();
    let sk = SigningKey::from_bytes(&seed);
    let url = format!("ws://{addr}{NODE_TUNNEL_PATH}");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let io = WsByteStream::tungstenite(ws);
    let (handle, _inbound, _task) =
        spawn_driver(io, yamux::Config::default(), yamux::Mode::Client, 8);
    let mut control = handle.open_stream(None).await.unwrap();
    write_control_frame(
        &mut control,
        &ControlFrame::Hello {
            node_id: NODE_ID.into(),
            pubkey: encode_pubkey(&sk.verifying_key()),
            proto: PROTO_VERSION,
            caps: vec![],
            credential: Some("not-this-nodes-token".into()),
        },
    )
    .await
    .unwrap();

    let frame = tokio::time::timeout(
        Duration::from_secs(5),
        read_control_frame_known(&mut control),
    )
    .await
    .expect("Rejected within 5s")
    .expect("frame ok");
    match frame {
        ControlFrame::Rejected { reason } => assert_eq!(reason, REASON_INVALID_CREDENTIAL),
        other => panic!("expected Rejected, got {other:?}"),
    }
    assert!(pins.get(NODE_ID).is_none());
    assert!(registry.is_empty());
}

/// First boot: the Node has no node token yet and presents its one-time
/// enrollment token; the handshake admits it and does NOT consume the token
/// (consumption is the enroll handshake's job).
#[tokio::test]
async fn node_tunnel_ws_admits_enrollment_token_without_consuming_it() {
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let node_tokens = Arc::new(std::sync::Mutex::new(
        crate::mqtt::NodeTokenStore::load(dir.path()),
    ));
    let enrollment_tokens = Arc::new(std::sync::Mutex::new(
        crate::mqtt::EnrollmentTokenStore::load(dir.path()),
    ));
    let enroll_token = enrollment_tokens
        .lock()
        .unwrap()
        .create_token(Duration::from_secs(3600), None);
    let (addr, registry, _mqtt) =
        spawn_accept_node_with_stores(pins.clone(), node_tokens, enrollment_tokens.clone()).await;

    let sk = SigningKey::from_bytes(&generate_device_seed());
    let node =
        handshake_over_ws_with_credential(addr, NODE_ID, &sk, None, Some(&enroll_token)).await;
    wait_for("tunnel online", 5, || registry.is_online(NODE_ID)).await;

    let pubkey = encode_pubkey(&sk.verifying_key());
    assert_eq!(
        pins.get(NODE_ID).as_deref(),
        Some(pubkey.as_str()),
        "the admitted Hello pins the device key"
    );
    assert_eq!(
        enrollment_tokens
            .lock()
            .unwrap()
            .validate_token_for(&enroll_token, NODE_ID),
        crate::mqtt::TokenValidation::Valid,
        "the tunnel handshake must not consume the enrollment token"
    );
    node.kill();
    registry.remove(NODE_ID);
}

/// Real `/node-tunnel` WS mount: a bad signature is rejected even when the
/// pubkey itself is the pinned one.
#[tokio::test]
async fn node_tunnel_ws_rejects_bad_proof() {
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let seed = generate_device_seed();
    let sk = SigningKey::from_bytes(&seed);
    pins.tofu_pin(NODE_ID, &encode_pubkey(&sk.verifying_key()))
        .unwrap();

    let (addr, _registry, _mqtt) = spawn_accept_node(pins, None).await;

    let url = format!("ws://{addr}{NODE_TUNNEL_PATH}");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let io = WsByteStream::tungstenite(ws);
    let (handle, _inbound, _task) =
        spawn_driver(io, yamux::Config::default(), yamux::Mode::Client, 8);
    let mut control = handle.open_stream(None).await.unwrap();
    write_control_frame(
        &mut control,
        &ControlFrame::Hello {
            node_id: NODE_ID.into(),
            pubkey: encode_pubkey(&sk.verifying_key()),
            proto: PROTO_VERSION,
            caps: vec![],
            credential: Some(TEST_NODE_TOKEN.into()),
        },
    )
    .await
    .unwrap();

    // Challenge arrives (the pin matched), but the proof signs the wrong nonce.
    let _nonce = match tokio::time::timeout(
        Duration::from_secs(5),
        read_control_frame_known(&mut control),
    )
    .await
    .expect("Challenge within 5s")
    .expect("frame ok")
    {
        ControlFrame::Challenge { nonce } => nonce,
        other => panic!("expected Challenge, got {other:?}"),
    };
    write_control_frame(
        &mut control,
        &ControlFrame::Proof {
            sig: sign_nonce(&sk, "not-the-nonce"),
        },
    )
    .await
    .unwrap();

    let frame = tokio::time::timeout(
        Duration::from_secs(5),
        read_control_frame_known(&mut control),
    )
    .await
    .expect("Rejected within 5s")
    .expect("frame ok");
    match frame {
        ControlFrame::Rejected { reason } => assert_eq!(reason, REASON_BAD_PROOF),
        other => panic!("expected Rejected, got {other:?}"),
    }
}

/// Happy-path real WS: Hello/Proof → Ok → tunnel online → HTTP /agents.
#[tokio::test]
async fn node_tunnel_ws_accept_then_proxy_agents() {
    let node_addr = spawn_fake_node_proxy().await;
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let (addr, registry, _mqtt) = spawn_accept_node(pins, Some(node_addr)).await;

    let seed = generate_device_seed();
    let sk = SigningKey::from_bytes(&seed);

    // Node-side: dial + handshake + forward HTTP streams to the fake :19900.
    let url = format!("ws://{addr}{NODE_TUNNEL_PATH}");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let io = WsByteStream::tungstenite(ws);
    let (handle, mut inbound, driver_task) =
        spawn_driver(io, yamux::Config::default(), yamux::Mode::Client, 64);
    let mut control = handle.open_stream(None).await.unwrap();
    write_control_frame(
        &mut control,
        &ControlFrame::Hello {
            node_id: NODE_ID.into(),
            pubkey: encode_pubkey(&sk.verifying_key()),
            proto: PROTO_VERSION,
            caps: vec!["http".into()],
            credential: Some(TEST_NODE_TOKEN.into()),
        },
    )
    .await
    .unwrap();
    let nonce = match read_control_frame_known(&mut control).await.unwrap() {
        ControlFrame::Challenge { nonce } => nonce,
        other => panic!("expected Challenge, got {other:?}"),
    };
    write_control_frame(
        &mut control,
        &ControlFrame::Proof {
            sig: sign_nonce(&sk, &nonce),
        },
    )
    .await
    .unwrap();
    match read_control_frame_known(&mut control).await.unwrap() {
        ControlFrame::Ok { .. } => {}
        other => panic!("expected Ok, got {other:?}"),
    }

    let inbound_task = tokio::spawn(async move {
        while let Some(mut stream) = inbound.recv().await {
            let mut tag = [0u8; 1];
            if stream.read_exact(&mut tag).await.is_err() {
                continue;
            }
            if tag[0] != STREAM_TAG_HTTP {
                let _ = stream.close().await;
                continue;
            }
            tokio::spawn(async move {
                if let Ok(tcp) = TcpStream::connect(node_addr).await {
                    let mut tcp = tcp.compat();
                    let _ = copy_bidirectional(&mut stream, &mut tcp, PIPE_IDLE_TIMEOUT).await;
                }
            });
        }
    });

    let ctrl_task = tokio::spawn(async move {
        loop {
            match read_control_frame_known(&mut control).await {
                Ok(ControlFrame::Ping { ts_ms }) => {
                    if write_control_frame(&mut control, &ControlFrame::Pong { ts_ms })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(ControlFrame::Pong { .. }) => {}
                _ => break,
            }
        }
    });

    // Wait until the Gateway marks the tunnel online.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !registry.is_online(NODE_ID) {
        if tokio::time::Instant::now() >= deadline {
            panic!("tunnel never came online");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let resp = proxy_http_via_tunnel(
        &registry,
        NODE_ID,
        &reqwest::Method::GET,
        "/agents",
        &axum::http::HeaderMap::new(),
        None,
    )
    .await
    .expect("proxy /agents over live /node-tunnel");
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json[0]["id"], "agent-1");

    registry.remove(NODE_ID);
    driver_task.abort();
    inbound_task.abort();
    ctrl_task.abort();
}

/// Supersede: the second handshake replaces the first session, and the old
/// session's teardown cannot remove the new one.
#[tokio::test]
async fn supersede_keeps_the_newer_session() {
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let (addr, registry, _mqtt) =
        spawn_accept_node(pins, Some(spawn_fake_node_proxy().await)).await;

    let seed = generate_device_seed();
    let sk_a = SigningKey::from_bytes(&seed);
    let seed_b = generate_device_seed();
    let sk_b = SigningKey::from_bytes(&seed_b);

    // Session A pins the key… so B must present the same key to be admitted.
    let _a = handshake_over_ws(addr, NODE_ID, &sk_a, None).await;
    let _b = handshake_over_ws(addr, NODE_ID, &sk_a, None).await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !registry.is_online(NODE_ID) {
        if tokio::time::Instant::now() >= deadline {
            panic!("superseding session never came online");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(registry.len(), 1, "one live session per node");

    // A stale epoch must not be able to touch or remove the current session.
    let live = registry.session(NODE_ID).expect("live session").epoch();
    let stale = live
        .checked_sub(1)
        .expect("the superseded session carried a real epoch");
    registry.touch(NODE_ID, stale);
    assert!(registry.is_online(NODE_ID));
    assert!(
        !registry.remove_if_current(NODE_ID, stale),
        "a superseded session's teardown must not remove the newer one"
    );
    assert!(registry.is_online(NODE_ID));

    registry.remove(NODE_ID);
    let _ = sk_b;
}

// ── P3: soak + fault injection ────────────────────────────────────────

/// Poll `cond` until it holds; fail with `what` if it never does.
async fn wait_for(what: &str, secs: u64, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Soak: 50 sequential requests must ride **one** pooled HTTP stream and be
/// counted once each — and those numbers must reach the Gateway totals, not
/// stay in the session a reader can no longer see after teardown.
#[tokio::test]
async fn fifty_requests_ride_one_stream_and_are_counted() {
    let node_addr = spawn_fake_node_proxy().await;
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let (addr, registry, _mqtt) = spawn_accept_node(pins, None).await;
    let sk = SigningKey::from_bytes(&generate_device_seed());
    let node = handshake_over_ws(addr, NODE_ID, &sk, Some(node_addr)).await;
    wait_for("tunnel online", 5, || registry.is_online(NODE_ID)).await;

    for i in 0..50 {
        let resp = proxy_http_via_tunnel(
            &registry,
            NODE_ID,
            &reqwest::Method::GET,
            "/agents",
            &axum::http::HeaderMap::new(),
            None,
        )
        .await
        .unwrap_or_else(|e| panic!("request {i} over a healthy tunnel: {e}"));
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        // Drain: an undrained body closes the connection and would defeat the
        // reuse this test is about.
        axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
    }

    let session = registry.session(NODE_ID).expect("live session");
    let c = session.stats().snapshot();
    assert_eq!(c.http_requests, 50);
    assert_eq!(
        c.http_streams_opened, 1,
        "50 requests must share one stream"
    );
    assert_eq!(c.http_failures, 0);

    let totals = registry.totals();
    assert_eq!(totals.http_requests, 50, "session numbers reach the totals");
    assert_eq!(totals.http_streams_opened, 1);
    assert_eq!(totals.accepted, 1);
    node.kill();
}

/// Fault: the session is torn down while a request is on the wire. The
/// request must fail **fast** — a 30 s header timeout is a hang the caller
/// cannot tell from a slow Node.
#[tokio::test]
async fn a_removed_tunnel_fails_an_in_flight_request_fast() {
    let node_addr = spawn_fake_node_proxy().await;
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let (addr, registry, _mqtt) = spawn_accept_node(pins, None).await;
    let sk = SigningKey::from_bytes(&generate_device_seed());
    let node = handshake_over_ws(addr, NODE_ID, &sk, Some(node_addr)).await;
    wait_for("tunnel online", 5, || registry.is_online(NODE_ID)).await;

    let registry_for_req = registry.clone();
    let inflight = tokio::spawn(async move {
        proxy_http_via_tunnel(
            &registry_for_req,
            NODE_ID,
            &reqwest::Method::GET,
            "/slow",
            &axum::http::HeaderMap::new(),
            None,
        )
        .await
    });
    wait_for("the /slow request to be on the wire", 5, || {
        registry
            .session(NODE_ID)
            .map(|s| s.stats().snapshot().http_streams_opened)
            .unwrap_or(0)
            >= 1
    })
    .await;

    let killed_at = tokio::time::Instant::now();
    registry.remove(NODE_ID);

    let outcome = tokio::time::timeout(Duration::from_secs(5), inflight)
        .await
        .expect("an in-flight request must fail with its session, not wait out 30 s")
        .unwrap();
    assert!(outcome.is_err(), "a dead tunnel must not answer");
    assert!(killed_at.elapsed() < Duration::from_secs(5));
    node.kill();
}

/// Fault: the Node's transport dies with no Goaway — the session must be
/// reaped on its own, not linger until the keepalive window expires.
#[tokio::test]
async fn a_dead_node_transport_reaps_its_session() {
    let node_addr = spawn_fake_node_proxy().await;
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let (addr, registry, _mqtt) = spawn_accept_node(pins, None).await;
    let sk = SigningKey::from_bytes(&generate_device_seed());
    let node = handshake_over_ws(addr, NODE_ID, &sk, Some(node_addr)).await;
    wait_for("tunnel online", 5, || registry.is_online(NODE_ID)).await;
    assert_eq!(registry.len(), 1);

    node.kill();

    wait_for("the session to be reaped", 5, || registry.is_empty()).await;
    assert!(!registry.is_online(NODE_ID));
    assert!(registry.session(NODE_ID).is_none());
}

/// Direction by tag: a Node-opened `STREAM_TAG_HTTP` is closed, counted as a
/// refusal, and never bridged to anything.
#[tokio::test]
async fn a_node_opened_http_stream_is_refused_and_counted() {
    let node_addr = spawn_fake_node_proxy().await;
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let (addr, registry, _mqtt) = spawn_accept_node(pins, None).await;
    let sk = SigningKey::from_bytes(&generate_device_seed());
    let node = handshake_over_ws(addr, NODE_ID, &sk, Some(node_addr)).await;
    wait_for("tunnel online", 5, || registry.is_online(NODE_ID)).await;

    let mut stream = node.open_stream(Some(STREAM_TAG_HTTP)).await.unwrap();
    let mut buf = [0u8; 16];
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
        .await
        .expect("refusal within 5s")
        .expect("read ok");
    assert_eq!(
        read, 0,
        "the Gateway closes the stream instead of bridging it"
    );

    let c = registry
        .session(NODE_ID)
        .expect("live session")
        .stats()
        .snapshot();
    assert_eq!(c.inbound_streams_refused, 1);
    assert_eq!(registry.totals().inbound_streams_refused, 1);
    node.kill();
}

/// The tunnel table is a hard cap: a full table refuses the upgrade (503)
/// and counts the refusal.
#[tokio::test]
async fn a_full_tunnel_table_refuses_new_handshakes() {
    let dir = tempfile::tempdir().unwrap();
    let pins = Arc::new(NodeTunnelPinStore::load_or_empty(dir.path().join("pins.json")).unwrap());
    let (addr, registry, _mqtt) = spawn_accept_node(pins, None).await;

    // Real sessions, just idle: one duplex pair per slot, the same shape an
    // accepted tunnel has.
    let mut keep_alive = Vec::new();
    for i in 0..super::accept::MAX_TUNNELS {
        let (gw_io, node_io) = duplex_pair();
        let (handle, _inbound, task) =
            spawn_driver(gw_io, yamux::Config::default(), yamux::Mode::Server, 8);
        let epoch = registry.next_epoch();
        registry.insert(format!("node-{i}"), epoch, handle, vec![task]);
        keep_alive.push(node_io);
    }
    assert_eq!(registry.len(), super::accept::MAX_TUNNELS);

    let url = format!("ws://{addr}{NODE_TUNNEL_PATH}");
    match tokio_tungstenite::connect_async(&url).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            assert_eq!(resp.status(), 503, "a full table answers 503")
        }
        Err(e) => panic!("expected an HTTP refusal, got {e:?}"),
        Ok(_) => panic!("a full table must not accept another tunnel"),
    }
    assert!(registry.totals().rejected >= 1, "the refusal is counted");
    assert_eq!(registry.len(), super::accept::MAX_TUNNELS);
    drop(keep_alive);
}

/// Dial `/node-tunnel` as a Node with the default test credential, run the
/// handshake, return the live driver handle so the caller keeps the session
/// open.
async fn handshake_over_ws(
    addr: SocketAddr,
    node_id: &str,
    sk: &SigningKey,
    node_addr: Option<SocketAddr>,
) -> NodeSide {
    handshake_over_ws_with_credential(addr, node_id, sk, node_addr, Some(TEST_NODE_TOKEN)).await
}

/// Same as [`handshake_over_ws`] with an explicit Hello credential (`None`
/// sends no credential at all).
async fn handshake_over_ws_with_credential(
    addr: SocketAddr,
    node_id: &str,
    sk: &SigningKey,
    node_addr: Option<SocketAddr>,
    credential: Option<&str>,
) -> NodeSide {
    let url = format!("ws://{addr}{NODE_TUNNEL_PATH}");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let io = WsByteStream::tungstenite(ws);
    let (handle, mut inbound, driver_task) =
        spawn_driver(io, yamux::Config::default(), yamux::Mode::Client, 8);
    // The receiver has to be consumed: the driver returns the moment its
    // inbound send fails, so a Node that stopped accepting Gateway-opened
    // streams would look exactly like a dead tunnel. With no `node_addr` the
    // streams are closed instead of forwarded — the handshake is all we want.
    let inbound_task = tokio::spawn(async move {
        while let Some(mut stream) = inbound.recv().await {
            let mut tag = [0u8; 1];
            if stream.read_exact(&mut tag).await.is_err() {
                continue;
            }
            let Some(node_addr) = node_addr else {
                let _ = stream.close().await;
                continue;
            };
            if tag[0] != STREAM_TAG_HTTP {
                let _ = stream.close().await;
                continue;
            }
            tokio::spawn(async move {
                if let Ok(tcp) = TcpStream::connect(node_addr).await {
                    let mut tcp = tcp.compat();
                    let _ = copy_bidirectional(&mut stream, &mut tcp, PIPE_IDLE_TIMEOUT).await;
                }
            });
        }
    });
    let mut control = handle.open_stream(None).await.unwrap();
    write_control_frame(
        &mut control,
        &ControlFrame::Hello {
            node_id: node_id.into(),
            pubkey: encode_pubkey(&sk.verifying_key()),
            proto: PROTO_VERSION,
            caps: vec![],
            credential: credential.map(str::to_string),
        },
    )
    .await
    .unwrap();
    let nonce = match read_control_frame_known(&mut control).await.unwrap() {
        ControlFrame::Challenge { nonce } => nonce,
        other => panic!("expected Challenge, got {other:?}"),
    };
    write_control_frame(
        &mut control,
        &ControlFrame::Proof {
            sig: sign_nonce(sk, &nonce),
        },
    )
    .await
    .unwrap();
    match read_control_frame_known(&mut control).await.unwrap() {
        ControlFrame::Ok { .. } => {}
        other => panic!("expected Ok, got {other:?}"),
    }
    let keepalive = tokio::spawn(async move {
        loop {
            match read_control_frame_known(&mut control).await {
                Ok(ControlFrame::Ping { ts_ms }) => {
                    if write_control_frame(&mut control, &ControlFrame::Pong { ts_ms })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(ControlFrame::Pong { .. }) => {}
                _ => break,
            }
        }
    });
    NodeSide {
        handle,
        keepalive,
        driver: driver_task,
        inbound: inbound_task,
    }
}

/// A Node that completed the handshake, kept alive by its driver task.
struct NodeSide {
    handle: acowork_core::relay::driver::YamuxDriverHandle,
    keepalive: tokio::task::JoinHandle<()>,
    driver: tokio::task::JoinHandle<()>,
    inbound: tokio::task::JoinHandle<()>,
}

impl NodeSide {
    /// Drop the WebSocket the way a network failure does: the driver task owns
    /// it, so aborting it closes the connection and nothing else.
    fn kill(&self) {
        self.driver.abort();
        self.keepalive.abort();
        self.inbound.abort();
    }

    /// Open a stream from the Node side, the direction a Node should only use
    /// for `STREAM_TAG_MQTT` or `STREAM_TAG_GATEWAY_HTTP` (see the direction
    /// table in `accept.rs`).
    fn open_stream(
        &self,
        tag: Option<u8>,
    ) -> impl std::future::Future<Output = anyhow::Result<yamux::Stream>> {
        let handle = self.handle.clone();
        async move { handle.open_stream(tag).await }
    }
}

/// Credential stores backed by a fresh tempdir: `node_tokens.json` carries
/// [`TEST_NODE_TOKEN`] for [`NODE_ID`], the enrollment store starts empty.
fn test_credential_stores() -> (
    crate::mqtt::SharedNodeTokenStore,
    crate::mqtt::SharedEnrollmentTokenStore,
) {
    let dir = tempfile::tempdir().unwrap();
    let node_tokens_json = serde_json::json!({
        NODE_ID: {
            "node_id": NODE_ID,
            "token": TEST_NODE_TOKEN,
            "created_at": "2026-01-01T00:00:00Z",
        }
    });
    std::fs::write(
        dir.path().join("node_tokens.json"),
        node_tokens_json.to_string(),
    )
    .unwrap();
    let node_tokens = Arc::new(std::sync::Mutex::new(
        crate::mqtt::NodeTokenStore::load(dir.path()),
    ));
    let enrollment_tokens = Arc::new(std::sync::Mutex::new(
        crate::mqtt::EnrollmentTokenStore::load(dir.path()),
    ));
    (node_tokens, enrollment_tokens)
}

/// Mount the real `/node-tunnel` router on a loopback listener with the
/// default test credential stores.
async fn spawn_accept_node(
    pins: Arc<NodeTunnelPinStore>,
    _node_addr: Option<SocketAddr>,
) -> (
    SocketAddr,
    Arc<NodeTunnelRegistry>,
    tokio::task::JoinHandle<()>,
) {
    let (node_tokens, enrollment_tokens) = test_credential_stores();
    spawn_accept_node_with_stores(pins, node_tokens, enrollment_tokens).await
}

/// Mount the real `/node-tunnel` router with explicit credential stores (for
/// tests that seed their own tokens, e.g. the enrollment-token path).
async fn spawn_accept_node_with_stores(
    pins: Arc<NodeTunnelPinStore>,
    node_tokens: crate::mqtt::SharedNodeTokenStore,
    enrollment_tokens: crate::mqtt::SharedEnrollmentTokenStore,
) -> (
    SocketAddr,
    Arc<NodeTunnelRegistry>,
    tokio::task::JoinHandle<()>,
) {
    let registry = Arc::new(NodeTunnelRegistry::new());
    // A broker that refuses immediately: MQTT is Node-opened now, so nothing
    // connects here unless a test opens an MQTT stream.
    let mqtt = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mqtt_addr = mqtt.local_addr().unwrap();
    let mqtt_task = tokio::spawn(async move { while mqtt.accept().await.is_ok() {} });
    let gateway_http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_http_addr = gateway_http.local_addr().unwrap();
    let _gateway_http_task = tokio::spawn(async move {
        while gateway_http.accept().await.is_ok() {}
    });

    let accept_state = NodeTunnelAcceptState {
        registry: registry.clone(),
        pins,
        enabled: true,
        ip_allowlist: crate::service::security::IpAllowlist::new(vec![]),
        mqtt_broker: mqtt_addr,
        gateway_http: gateway_http_addr,
        node_tokens: Some(node_tokens),
        enrollment_tokens: Some(enrollment_tokens),
        handshake_slots: Arc::new(tokio::sync::Semaphore::new(
            super::accept::MAX_HANDSHAKE_SLOTS,
        )),
    };
    let app = mount_node_tunnel_route(Router::new(), accept_state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (addr, registry, mqtt_task)
}
