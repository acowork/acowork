//! `/node-tunnel` WS accept path (ADR-134 §5.3).
//!
//! Mounted **after** `build_router` (same pattern as `/mqtt`): outside the
//! HTTP bearer gate. Device authentication is the control-stream handshake.
//!
//! Stream direction is decided by the **stream tag**, not by a "only the
//! Gateway opens" rule (ADR-134 §5.1):
//!
//! | stream                       | opener  | acceptor | handler                       |
//! |------------------------------|---------|----------|-------------------------------|
//! | control (no tag)             | Node    | Gateway  | Hello/Challenge/Proof + Ping  |
//! | `STREAM_TAG_HTTP`            | Gateway | Node     | Node dials `127.0.0.1:19900`  |
//! | `STREAM_TAG_MQTT`            | **Node**| Gateway  | bridges to the main broker    |
//! | `STREAM_TAG_GATEWAY_HTTP`    | **Node**| Gateway  | bridges to the main HTTP port |
//!
//! MQTT and Gateway-HTTP are Node-opened because the Node's clients — not the
//! Gateway — own when a connection exists and when it reconnects. With the
//! direction rule replaced by a tag whitelist, a reconnect is just "accept a
//! local TCP socket, open one stream", and the Gateway never has to guess.
//! `STREAM_TAG_GATEWAY_HTTP` is what a tunnel-mode Runtime's HTTP callbacks
//! ride: the Node accepts the Runtime's loopback HTTP connection on its local
//! bridge and opens one stream here per connection.
//!
//! The route sits outside the HTTP bearer gate, so the control handshake is
//! the whole gate: `Hello` must carry a credential proving the peer holds
//! this node's long-lived token (or a live one-time enrollment token), and
//! is checked **before** any TOFU pin is written or a Challenge is spent.

use std::net::SocketAddr;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use axum::extract::ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::io::{AsyncReadExt as _, AsyncWriteExt as _};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::compat::TokioAsyncReadCompatExt as _;

use acowork_core::node_tunnel::proto::{
    ControlFrame, PROTO_VERSION, REASON_BAD_PROOF, REASON_CREDENTIAL_REQUIRED,
    REASON_INVALID_CREDENTIAL, REASON_UNSUPPORTED_PROTO, decode_pubkey, generate_nonce,
    proto_is_supported, read_control_frame_known, verify_nonce_sig, write_control_frame,
};
use acowork_core::node_tunnel::tuning::{
    MAX_GATEWAY_HTTP_BRIDGES_PER_TUNNEL, MAX_MQTT_BRIDGES_PER_TUNNEL, yamux_config,
};
use acowork_core::relay::driver::{copy_bidirectional, spawn_driver};
use acowork_core::relay::ws_stream::{WsByteStream, WsReader, WsWriter};
use acowork_core::relay::{
    PIPE_IDLE_TIMEOUT, STREAM_TAG_GATEWAY_HTTP, STREAM_TAG_MQTT, TEARDOWN_GRACE,
};

use super::registry::SharedNodeTunnelRegistry;
use super::stats::TunnelStats;
use crate::model::node_tunnel_pins::NodeTunnelPinStore;

/// HTTP path for the reverse tunnel upgrade.
pub const NODE_TUNNEL_PATH: &str = "/node-tunnel";

/// Suggested Ping interval returned in `Ok` (soft; hard ceiling is idle timeout).
const KEEPALIVE_S: u64 = 20;

/// Deadline for each handshake step. `/node-tunnel` sits outside the bearer
/// gate, so an unauthenticated peer must not be able to hold a yamux driver
/// plus tasks open by simply never sending a frame.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Hard cap on concurrently accepted tunnels. The accept side allocates a
/// yamux driver and several tasks per tunnel, so an unbounded table is a
/// cheap memory-exhaustion target on a publicly reachable listener.
pub const MAX_TUNNELS: usize = 512;

/// Cap on handshakes in flight (upgraded WS whose tunnel is not yet in the
/// registry). The permit is taken at upgrade and released when [`run_accept`]
/// resolves — accepted sessions then count against [`MAX_TUNNELS`]. Without
/// it an unauthenticated peer could park unbounded yamux drivers outside
/// the tunnel table just by staying silent within the handshake deadline.
pub const MAX_HANDSHAKE_SLOTS: usize = 512;

/// Dependencies injected into the `/node-tunnel` handler.
#[derive(Clone)]
pub struct NodeTunnelAcceptState {
    pub registry: SharedNodeTunnelRegistry,
    pub pins: Arc<NodeTunnelPinStore>,
    /// When false, the route answers 503 (feature off).
    pub enabled: bool,
    /// Peer-IP allowlist re-check (route sits outside the allowlist layer).
    pub ip_allowlist: crate::service::security::IpAllowlist,
    /// Main MQTT broker (`127.0.0.1:{port}`) — the Gateway bridges each
    /// Node-opened `STREAM_TAG_MQTT` stream here, so the Node's MQTT client
    /// reaches the **main** broker (not the remote strict listener).
    pub mqtt_broker: SocketAddr,
    /// Main Gateway HTTP listener (`127.0.0.1:{port}`) — the Gateway bridges
    /// each Node-opened `STREAM_TAG_GATEWAY_HTTP` stream here, so a
    /// tunnel-mode Runtime's HTTP callbacks reach the **main** HTTP surface.
    pub gateway_http: SocketAddr,
    /// ADR-055 Phase 5a long-lived per-node tokens. `None` fails every
    /// handshake closed (no credential source → nobody is admitted).
    pub node_tokens: Option<crate::mqtt::SharedNodeTokenStore>,
    /// One-time enrollment tokens — a first-boot Node presents its
    /// enrollment token in `Hello` until the enroll reply swaps in the node
    /// token. Validated here, never consumed (consumption is enroll's job).
    pub enrollment_tokens: Option<crate::mqtt::SharedEnrollmentTokenStore>,
    /// Shared handshake-slot pool (see [`MAX_HANDSHAKE_SLOTS`]).
    pub handshake_slots: Arc<Semaphore>,
}

/// Attach `/node-tunnel` onto an already-built router (AFTER `build_router`).
pub fn mount_node_tunnel_route<S>(app: Router<S>, state: NodeTunnelAcceptState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    app.route(
        NODE_TUNNEL_PATH,
        get(
            move |ws: WebSocketUpgrade, ConnectInfo(peer): ConnectInfo<SocketAddr>| {
                let state = state.clone();
                async move { node_tunnel_upgrade(ws, peer, state).await }
            },
        ),
    )
}

async fn node_tunnel_upgrade(
    ws: WebSocketUpgrade,
    peer: SocketAddr,
    state: NodeTunnelAcceptState,
) -> Response {
    if !state.enabled {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if state.registry.len() >= MAX_TUNNELS {
        tracing::warn!(
            peer = %peer.ip(),
            tunnels = state.registry.len(),
            "node-tunnel: refusing handshake; tunnel table full"
        );
        state.registry.counters().rejected();
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if !lan_bridge_allowed(&state.ip_allowlist, peer) {
        tracing::warn!(
            peer = %peer.ip(),
            "blocked by security.allowed_node_ips (node-tunnel)"
        );
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(handshake_permit) = state.handshake_slots.clone().try_acquire_owned() else {
        tracing::warn!(
            peer = %peer.ip(),
            "node-tunnel: refusing handshake; all handshake slots busy"
        );
        state.registry.counters().rejected();
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    ws.on_upgrade(move |socket| run_accept(socket, state, handshake_permit))
}

fn lan_bridge_allowed(allowlist: &crate::service::security::IpAllowlist, peer: SocketAddr) -> bool {
    allowlist.is_empty() || allowlist.allows_socket(peer)
}

async fn run_accept(
    ws: WebSocket,
    state: NodeTunnelAcceptState,
    _handshake_permit: OwnedSemaphorePermit,
) {
    let io = axum_ws_byte_stream(ws);
    let (handle, mut inbound, driver_task) =
        spawn_driver(io, yamux_config(), yamux::Mode::Server, 64);

    // First inbound stream is the control stream (Node is yamux Client).
    let mut control = match tokio::time::timeout(HANDSHAKE_TIMEOUT, inbound.recv()).await {
        Ok(Some(control)) => control,
        Ok(None) => {
            tracing::warn!("node-tunnel: no control stream before driver end");
            state.registry.counters().rejected();
            driver_task.abort();
            return;
        }
        Err(_) => {
            tracing::warn!("node-tunnel: no control stream within handshake timeout");
            state.registry.counters().rejected();
            driver_task.abort();
            return;
        }
    };

    let hello =
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, read_control_frame_known(&mut control)).await
        {
            Ok(Ok(ControlFrame::Hello {
                node_id,
                pubkey,
                proto,
                caps: _,
                credential,
            })) => {
                if !proto_is_supported(proto) {
                    reject(&mut control, REASON_UNSUPPORTED_PROTO).await;
                    state.registry.counters().rejected();
                    driver_task.abort();
                    return;
                }
                (node_id, pubkey, credential)
            }
            Ok(Ok(other)) => {
                tracing::warn!(?other, "node-tunnel: expected Hello");
                state.registry.counters().rejected();
                driver_task.abort();
                return;
            }
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "node-tunnel: hello read failed");
                state.registry.counters().rejected();
                driver_task.abort();
                return;
            }
            Err(_) => {
                tracing::warn!("node-tunnel: hello not received within handshake timeout");
                state.registry.counters().rejected();
                driver_task.abort();
                return;
            }
        };

    let (node_id, pubkey_b64, credential) = hello;
    // The credential gate runs before any TOFU pin write, pubkey decode or
    // Challenge: an unauthenticated caller must neither squat a `node_id`'s
    // pin nor make the Gateway spend Ed25519 work / a tunnel slot on it.
    let Some(credential) = credential.filter(|c| !c.is_empty()) else {
        tracing::warn!(%node_id, "node-tunnel: Hello carried no credential");
        reject(&mut control, REASON_CREDENTIAL_REQUIRED).await;
        state.registry.counters().rejected();
        driver_task.abort();
        return;
    };
    if !credential_admits(
        state.node_tokens.as_ref(),
        state.enrollment_tokens.as_ref(),
        &node_id,
        &credential,
    ) {
        tracing::warn!(%node_id, "node-tunnel: Hello credential rejected");
        reject(&mut control, REASON_INVALID_CREDENTIAL).await;
        state.registry.counters().rejected();
        driver_task.abort();
        return;
    }
    let vk = match decode_pubkey(&pubkey_b64) {
        Ok(k) => k,
        Err(e) => {
            reject(&mut control, &format!("invalid pubkey: {e}")).await;
            state.registry.counters().rejected();
            driver_task.abort();
            return;
        }
    };

    if let Err(reason) = state.pins.tofu_pin(&node_id, &pubkey_b64) {
        tracing::warn!(%node_id, "node-tunnel: pin check rejected the handshake");
        reject(&mut control, &reason).await;
        state.registry.counters().rejected();
        driver_task.abort();
        return;
    }

    let nonce = generate_nonce();
    if let Err(e) = write_control_frame(
        &mut control,
        &ControlFrame::Challenge {
            nonce: nonce.clone(),
        },
    )
    .await
    {
        tracing::warn!(error = %e, %node_id, "node-tunnel: challenge write failed");
        state.registry.counters().rejected();
        driver_task.abort();
        return;
    }

    let proof = match tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        read_control_frame_known(&mut control),
    )
    .await
    {
        Ok(Ok(ControlFrame::Proof { sig })) => sig,
        Ok(Ok(other)) => {
            tracing::warn!(?other, %node_id, "node-tunnel: expected Proof");
            state.registry.counters().rejected();
            driver_task.abort();
            return;
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, %node_id, "node-tunnel: proof read failed");
            state.registry.counters().rejected();
            driver_task.abort();
            return;
        }
        Err(_) => {
            tracing::warn!(%node_id, "node-tunnel: proof not received within handshake timeout");
            state.registry.counters().rejected();
            driver_task.abort();
            return;
        }
    };

    if !verify_nonce_sig(&vk, &nonce, &proof) {
        tracing::warn!(%node_id, "node-tunnel: proof signature rejected");
        reject(&mut control, REASON_BAD_PROOF).await;
        state.registry.counters().rejected();
        driver_task.abort();
        return;
    }

    if let Err(e) = write_control_frame(
        &mut control,
        &ControlFrame::Ok {
            keepalive_s: KEEPALIVE_S,
            proto: PROTO_VERSION,
        },
    )
    .await
    {
        tracing::warn!(error = %e, %node_id, "node-tunnel: Ok write failed");
        state.registry.counters().rejected();
        driver_task.abort();
        return;
    }

    // Publish the session BEFORE spawning anything that reports liveness or
    // tears it down, so both act on a session that already exists.
    let epoch = state.registry.next_epoch();
    let registry = state.registry.clone();
    let session = registry.insert(node_id.clone(), epoch, handle, vec![driver_task]);
    let stats = session.stats();
    stats.accepted();
    tracing::info!(%node_id, epoch, "node-tunnel: handshake Ok");

    let node_id_ctrl = node_id.clone();
    let registry_ctrl = registry.clone();
    let stats_ctrl = stats.clone();
    let ctrl_task = tokio::spawn(async move {
        control_loop(&mut control, &registry_ctrl, &node_id_ctrl, epoch).await;
        if registry_ctrl.remove_if_current(&node_id_ctrl, epoch) {
            // One line per session, with what it actually carried: the
            // Gateway has no metrics registry, so this is the record.
            let c = stats_ctrl.snapshot();
            tracing::info!(
                node_id = %node_id_ctrl,
                epoch,
                http_requests = c.http_requests,
                http_streams = c.http_streams_opened,
                http_failures = c.http_failures,
                http_replays = c.http_replays,
                mqtt_bridges = c.mqtt_bridges_opened,
                gateway_http_bridges = c.gateway_http_bridges_opened,
                "node-tunnel: session closed"
            );
        }
    });
    registry.attach(&node_id, epoch, ctrl_task);

    let inbound_task = tokio::spawn(dispatch_inbound(
        inbound,
        state.mqtt_broker,
        state.gateway_http,
        node_id.clone(),
        stats,
    ));
    registry.attach(&node_id, epoch, inbound_task);
}

/// Send `Rejected` and hold the stream briefly so the peer reads it before
/// the yamux driver is torn down.
async fn reject(control: &mut yamux::Stream, reason: &str) {
    let _ = write_control_frame(
        control,
        &ControlFrame::Rejected {
            reason: reason.to_string(),
        },
    )
    .await;
    tokio::time::sleep(TEARDOWN_GRACE).await;
}

/// Whether `credential` authenticates `node_id` for the tunnel: its
/// long-lived node token, or an enrollment token that is live (not expired,
/// not consumed, bound to this node when bound at all). An enrollment token
/// is only *validated* here — consuming it is the enroll handshake's job, so
/// a bogus tunnel attempt cannot burn an operator's one-time token.
fn credential_admits(
    node_tokens: Option<&crate::mqtt::SharedNodeTokenStore>,
    enrollment_tokens: Option<&crate::mqtt::SharedEnrollmentTokenStore>,
    node_id: &str,
    credential: &str,
) -> bool {
    if let Some(store) = node_tokens
        && store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .node_token_matches(node_id, credential)
    {
        return true;
    }
    if let Some(store) = enrollment_tokens
        && store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .validate_token_for(credential, node_id)
            == crate::mqtt::TokenValidation::Valid
    {
        return true;
    }
    false
}

/// Route every stream the Node opens by its first byte (the tag).
///
/// Only the Node-opened directions — `STREAM_TAG_MQTT` (to the main broker)
/// and `STREAM_TAG_GATEWAY_HTTP` (to the main HTTP listener) — are accepted.
/// `STREAM_TAG_HTTP` is Gateway-opened, so a Node presenting it is either a
/// bug or an attempt to reach the Gateway's own HTTP surface without going
/// through the main listener — close it and say so.
pub(super) async fn dispatch_inbound(
    mut inbound: mpsc::Receiver<yamux::Stream>,
    mqtt_broker: SocketAddr,
    gateway_http: SocketAddr,
    node_id: String,
    stats: TunnelStats,
) {
    let bridges = Arc::new(Semaphore::new(MAX_MQTT_BRIDGES_PER_TUNNEL));
    let http_bridges = Arc::new(Semaphore::new(MAX_GATEWAY_HTTP_BRIDGES_PER_TUNNEL));
    while let Some(mut stream) = inbound.recv().await {
        let mut tag = [0u8; 1];
        if stream.read_exact(&mut tag).await.is_err() {
            continue;
        }
        match tag[0] {
            STREAM_TAG_MQTT => {
                let Ok(permit) = bridges.clone().try_acquire_owned() else {
                    stats.mqtt_bridge_refused();
                    tracing::warn!(
                        %node_id,
                        "node-tunnel: MQTT bridge limit reached; refusing a node-opened stream"
                    );
                    let _ = stream.close().await;
                    continue;
                };
                stats.mqtt_bridge_opened();
                let node_id = node_id.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    match TcpStream::connect(mqtt_broker).await {
                        Ok(tcp) => {
                            let mut tcp = tcp.compat();
                            tracing::debug!(%node_id, %mqtt_broker, "node-tunnel: MQTT bridge up");
                            let _ =
                                copy_bidirectional(&mut stream, &mut tcp, PIPE_IDLE_TIMEOUT).await;
                        }
                        Err(e) => tracing::warn!(
                            %node_id,
                            error = %e,
                            %mqtt_broker,
                            "node-tunnel: cannot reach main MQTT broker"
                        ),
                    }
                });
            }
            STREAM_TAG_GATEWAY_HTTP => {
                let Ok(permit) = http_bridges.clone().try_acquire_owned() else {
                    stats.gateway_http_bridge_refused();
                    tracing::warn!(
                        %node_id,
                        "node-tunnel: Gateway HTTP bridge limit reached; refusing a node-opened stream"
                    );
                    let _ = stream.close().await;
                    continue;
                };
                stats.gateway_http_bridge_opened();
                let node_id = node_id.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    match TcpStream::connect(gateway_http).await {
                        Ok(tcp) => {
                            let mut tcp = tcp.compat();
                            tracing::debug!(
                                %node_id,
                                %gateway_http,
                                "node-tunnel: Gateway HTTP bridge up"
                            );
                            let _ =
                                copy_bidirectional(&mut stream, &mut tcp, PIPE_IDLE_TIMEOUT).await;
                        }
                        Err(e) => tracing::warn!(
                            %node_id,
                            error = %e,
                            %gateway_http,
                            "node-tunnel: cannot reach main Gateway HTTP listener"
                        ),
                    }
                });
            }
            other => {
                stats.inbound_stream_refused();
                tracing::warn!(
                    %node_id,
                    tag = other,
                    "node-tunnel: node opened a stream with a tag this direction does not allow; closing"
                );
                let _ = stream.close().await;
            }
        }
    }
}

/// Gateway owns NAT keepalive (ADR-134 §5.1): send Ping every
/// [`KEEPALIVE_S`], tear down if no Pong lands inside `PIPE_IDLE_TIMEOUT`.
/// Node replies to Ping; either side may also answer a peer Ping.
async fn control_loop(
    control: &mut yamux::Stream,
    registry: &SharedNodeTunnelRegistry,
    node_id: &str,
    epoch: u64,
) {
    let keepalive = Duration::from_secs(KEEPALIVE_S.max(1));
    let mut ping_tick = tokio::time::interval(keepalive);
    ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // First tick is immediate — skip so we do not Ping before the peer is ready.
    ping_tick.tick().await;
    let mut last_pong = tokio::time::Instant::now();
    registry.touch(node_id, epoch);

    loop {
        tokio::select! {
            frame = read_control_frame_known(control) => {
                match frame {
                    Ok(ControlFrame::Ping { ts_ms }) => {
                        registry.touch(node_id, epoch);
                        last_pong = tokio::time::Instant::now();
                        if write_control_frame(control, &ControlFrame::Pong { ts_ms })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(ControlFrame::Pong { .. }) => {
                        registry.touch(node_id, epoch);
                        last_pong = tokio::time::Instant::now();
                    }
                    Ok(ControlFrame::Goaway { reason }) => {
                        tracing::info!(%node_id, %reason, "node-tunnel: peer Goaway");
                        break;
                    }
                    Ok(other) => {
                        tracing::debug!(%node_id, ?other, "node-tunnel: unexpected control frame");
                    }
                    Err(e) => {
                        tracing::info!(%node_id, error = %e, "node-tunnel: control stream ended");
                        break;
                    }
                }
            }
            _ = ping_tick.tick() => {
                if last_pong.elapsed() >= PIPE_IDLE_TIMEOUT {
                    tracing::warn!(%node_id, "node-tunnel: keepalive timeout (no Pong)");
                    break;
                }
                let ts_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
                if write_control_frame(control, &ControlFrame::Ping { ts_ms })
                    .await
                    .is_err()
                {
                    tracing::info!(%node_id, "node-tunnel: Ping write failed");
                    break;
                }
            }
        }
    }
}

// ── axum WebSocket → WsByteStream (same shape as acowork-relay) ─────

struct AxumWsReader {
    stream: SplitStream<WebSocket>,
}

impl WsReader for AxumWsReader {
    fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<std::io::Result<Option<Vec<u8>>>> {
        loop {
            match self.stream.poll_next_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(Ok(None)),
                Poll::Ready(Some(Err(e))) => {
                    return Poll::Ready(Err(std::io::Error::other(e.to_string())));
                }
                Poll::Ready(Some(Ok(msg))) => match msg {
                    AxumMessage::Binary(data) => return Poll::Ready(Ok(Some(data.to_vec()))),
                    AxumMessage::Text(_) => {
                        return Poll::Ready(Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "unexpected text WS frame",
                        )));
                    }
                    AxumMessage::Ping(_) | AxumMessage::Pong(_) => continue,
                    AxumMessage::Close(_) => return Poll::Ready(Ok(None)),
                },
            }
        }
    }
}

struct AxumWsWriter {
    sink: SplitSink<WebSocket, AxumMessage>,
}

impl WsWriter for AxumWsWriter {
    fn poll_send(&mut self, cx: &mut Context<'_>, data: &[u8]) -> Poll<std::io::Result<()>> {
        if let Err(e) = std::task::ready!(self.sink.poll_ready_unpin(cx)) {
            return Poll::Ready(Err(std::io::Error::other(e.to_string())));
        }
        if let Err(e) = self
            .sink
            .start_send_unpin(AxumMessage::Binary(data.to_vec().into()))
        {
            return Poll::Ready(Err(std::io::Error::other(e.to_string())));
        }
        match self.sink.poll_flush_unpin(cx) {
            Poll::Ready(Err(e)) => Poll::Ready(Err(std::io::Error::other(e.to_string()))),
            other => other.map(|_| Ok(())),
        }
    }
}

fn axum_ws_byte_stream(ws: WebSocket) -> WsByteStream {
    let (sink, stream) = ws.split();
    WsByteStream::new(
        Box::new(AxumWsReader { stream }),
        Box::new(AxumWsWriter { sink }),
    )
}
