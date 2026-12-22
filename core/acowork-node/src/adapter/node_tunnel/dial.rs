//! Outbound WS dial + yamux Client + stream fan-in (ADR-134).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ed25519_dalek::SigningKey;
use futures_util::io::{AsyncReadExt as _, AsyncWriteExt as _};
use parking_lot::Mutex;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio::task::JoinHandle;
use tokio_util::compat::TokioAsyncReadCompatExt as _;

use acowork_core::node_tunnel::tuning::yamux_config;
use acowork_core::node_tunnel::proto::{
    encode_pubkey, read_control_frame_known, sign_nonce, write_control_frame, ControlFrame,
    PROTO_VERSION,
};
use acowork_core::relay::driver::{copy_bidirectional, spawn_driver};
use acowork_core::relay::ws_stream::WsByteStream;
use acowork_core::relay::{PIPE_IDLE_TIMEOUT, STREAM_TAG_HTTP, STREAM_TAG_MQTT, TEARDOWN_GRACE};

const BACKOFF_MIN_SECS: u64 = 1;
const BACKOFF_MAX_SECS: u64 = 60;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Fallback Ping interval when Ok omits / zeros keepalive_s.
const DEFAULT_KEEPALIVE_S: u64 = 20;

/// Live handle for the tunnel supervisor (MQTT bridge port + shutdown).
pub struct NodeTunnelHandle {
    /// Loopback MQTT bridge the Node MQTT client should dial
    /// (`127.0.0.1:{port}`). Bound once for the supervisor lifetime so
    /// reconnects keep the same port (rumqttc can re-dial without a
    /// process restart).
    pub mqtt_bridge_port: Arc<Mutex<Option<u16>>>,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl NodeTunnelHandle {
    pub fn abort(self) {
        let _ = self.shutdown_tx.send(true);
        self.task.abort();
    }
}

/// Spawn the reconnecting tunnel supervisor.
///
/// `credentials` is the Node's live CONNECT-credential slot (same Arc the
/// MQTT client uses): `Hello.credential` is read from it on every dial, so
/// the Gateway admits the one-time enrollment token on first boot and the
/// node token after the enroll reply swaps the slot.
pub fn spawn_node_tunnel(
    tunnel_url: String,
    node_id: String,
    signing_key: SigningKey,
    proxy_port: u16,
    credentials: Arc<AsyncMutex<Option<String>>>,
) -> NodeTunnelHandle {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mqtt_bridge_port = Arc::new(Mutex::new(None));
    let mqtt_port_cell = mqtt_bridge_port.clone();
    let task = tokio::spawn(async move {
        supervise(
            tunnel_url,
            node_id,
            signing_key,
            proxy_port,
            mqtt_port_cell,
            credentials,
            shutdown_rx,
        )
        .await;
    });
    NodeTunnelHandle {
        mqtt_bridge_port,
        shutdown_tx,
        task,
    }
}

async fn supervise(
    tunnel_url: String,
    node_id: String,
    signing_key: SigningKey,
    proxy_port: u16,
    mqtt_bridge_port: Arc<Mutex<Option<u16>>>,
    credentials: Arc<AsyncMutex<Option<String>>>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    // Stable MQTT bridge listener for the whole supervisor life — port
    // must not change across tunnel reconnects (ADR-134 review fix).
    let mqtt_listener = match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(%node_id, error = %e, "node-tunnel: MQTT bridge bind failed");
            return;
        }
    };
    let bridge_port = match mqtt_listener.local_addr() {
        Ok(a) => a.port(),
        Err(e) => {
            tracing::error!(%node_id, error = %e, "node-tunnel: MQTT bridge addr failed");
            return;
        }
    };
    *mqtt_bridge_port.lock() = Some(bridge_port);
    tracing::info!(%node_id, bridge_port, "node-tunnel MQTT bridge listening (stable)");
    let mqtt_listener = Arc::new(mqtt_listener);

    let mut backoff = BACKOFF_MIN_SECS;
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        match run_once(
            &tunnel_url,
            &node_id,
            &signing_key,
            proxy_port,
            mqtt_listener.clone(),
            &credentials,
            shutdown_rx.clone(),
        )
        .await
        {
            Ok(()) => {
                tracing::info!(%node_id, "node-tunnel session ended; reconnecting");
                backoff = BACKOFF_MIN_SECS;
            }
            Err(e) => {
                tracing::warn!(%node_id, error = %e, backoff_s = backoff, "node-tunnel failed");
            }
        }
        // Keep mqtt_bridge_port published — rumqttc re-dials the same port.
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
        }
        backoff = (backoff.saturating_mul(2)).min(BACKOFF_MAX_SECS);
    }
    *mqtt_bridge_port.lock() = None;
}

async fn run_once(
    tunnel_url: &str,
    node_id: &str,
    signing_key: &SigningKey,
    proxy_port: u16,
    mqtt_listener: Arc<TcpListener>,
    credentials: &AsyncMutex<Option<String>>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let (ws, _) = tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(tunnel_url))
        .await
        .map_err(|_| "connect timeout".to_string())?
        .map_err(|e| format!("ws connect: {e}"))?;

    let io = WsByteStream::tungstenite(ws);
    let (handle, mut inbound, driver_task) =
        spawn_driver(io, yamux_config(), yamux::Mode::Client, 64);

    // Control stream (opened by us — Client).
    let mut control = handle
        .open_stream(None)
        .await
        .map_err(|e| format!("open control: {e}"))?;

    let pubkey = encode_pubkey(&signing_key.verifying_key());
    // ADR-134 credential gate: the Gateway admits only a Hello carrying this
    // node's long-lived token or a live enrollment token (first boot).
    let credential = credentials.lock().await.clone();
    write_control_frame(
        &mut control,
        &ControlFrame::Hello {
            node_id: node_id.to_string(),
            pubkey,
            proto: PROTO_VERSION,
            caps: vec!["http".into(), "mqtt".into()],
            credential,
        },
    )
    .await?;

    let nonce = match read_control_frame_known(&mut control).await? {
        ControlFrame::Challenge { nonce } => nonce,
        ControlFrame::Rejected { reason } => {
            driver_task.abort();
            return Err(format!("rejected: {reason}"));
        }
        other => {
            driver_task.abort();
            return Err(format!("expected Challenge, got {other:?}"));
        }
    };

    let sig = sign_nonce(signing_key, &nonce);
    write_control_frame(&mut control, &ControlFrame::Proof { sig }).await?;

    let keepalive_s = match read_control_frame_known(&mut control).await? {
        ControlFrame::Ok { keepalive_s, .. } => {
            tracing::info!(%node_id, keepalive_s, "node-tunnel handshake Ok");
            if keepalive_s == 0 {
                DEFAULT_KEEPALIVE_S
            } else {
                keepalive_s
            }
        }
        ControlFrame::Rejected { reason } => {
            driver_task.abort();
            return Err(format!("rejected: {reason}"));
        }
        other => {
            driver_task.abort();
            return Err(format!("expected Ok, got {other:?}"));
        }
    };

    let node_id_owned = node_id.to_string();
    let ctrl_task = tokio::spawn(async move {
        // Gateway owns Ping; Node answers Pong. Also tolerate a peer that
        // never Pings by answering if we ever see one, and exit on idle.
        let idle = PIPE_IDLE_TIMEOUT;
        let keepalive = Duration::from_secs(keepalive_s.max(1));
        let mut watchdog = tokio::time::interval(keepalive);
        watchdog.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        watchdog.tick().await;
        let mut last_activity = tokio::time::Instant::now();
        loop {
            tokio::select! {
                frame = read_control_frame_known(&mut control) => {
                    match frame {
                        Ok(ControlFrame::Ping { ts_ms }) => {
                            last_activity = tokio::time::Instant::now();
                            if write_control_frame(&mut control, &ControlFrame::Pong { ts_ms })
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(ControlFrame::Pong { .. }) => {
                            last_activity = tokio::time::Instant::now();
                        }
                        Ok(ControlFrame::Goaway { reason }) => {
                            tracing::info!(node_id = %node_id_owned, %reason, "node-tunnel Goaway");
                            break;
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                _ = watchdog.tick() => {
                    if last_activity.elapsed() >= idle {
                        tracing::warn!(
                            node_id = %node_id_owned,
                            "node-tunnel: control idle (no Ping from Gateway)"
                        );
                        break;
                    }
                }
            }
        }
        tokio::time::sleep(TEARDOWN_GRACE).await;
    });

    let http_target = SocketAddr::from(([127, 0, 0, 1], proxy_port));
    let inbound_task = tokio::spawn(async move {
        while let Some(mut stream) = inbound.recv().await {
            let mut tag = [0u8; 1];
            if stream.read_exact(&mut tag).await.is_err() {
                continue;
            }
            match tag[0] {
                STREAM_TAG_HTTP => {
                    tokio::spawn(async move {
                        if let Ok(tcp) = TcpStream::connect(http_target).await {
                            let mut tcp = tcp.compat();
                            let _ = copy_bidirectional(&mut stream, &mut tcp, PIPE_IDLE_TIMEOUT)
                                .await;
                        }
                    });
                }
                other => {
                    // The Gateway never opens an MQTT stream (ADR-134 §5.1:
                    // MQTT is Node-opened) and has no other data direction
                    // toward us — anything else is a protocol error.
                    tracing::warn!(tag = other, "node-tunnel: unexpected inbound stream tag");
                    let _ = stream.close().await;
                }
            }
        }
    });

    // MQTT bridge (ADR-134 §5.1): every local MQTT connection the Node's
    // client makes — including each reconnect — gets its own stream, opened
    // from this side because this side is the one that knows it exists.
    let mut bridge_task = tokio::spawn(bridge_local_mqtt(
        handle.clone(),
        mqtt_listener.clone(),
        node_id.to_string(),
    ));

    tokio::select! {
        _ = shutdown_rx.changed() => {}
        _ = driver_task => {}
        _ = ctrl_task => {}
        _ = inbound_task => {}
        _ = &mut bridge_task => {}
    }
    // The listener outlives the session (it is bound once per supervisor), so
    // a detached accept loop would keep competing for the next session's
    // connections with a handle that is already dead.
    bridge_task.abort();
    Ok(())
}

/// Accept loopback MQTT connections on the **stable** bridge listener and
/// give each one its own `STREAM_TAG_MQTT` stream (Node-opened direction,
/// ADR-134 §5.1).
///
/// The Gateway no longer guesses when an MQTT connection is wanted: a client
/// dial (first connect, reconnect, second client) is exactly one stream, and
/// a client disconnect is exactly that stream ending.
async fn bridge_local_mqtt(
    handle: acowork_core::relay::driver::YamuxDriverHandle,
    listener: Arc<TcpListener>,
    node_id: String,
) {
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(%node_id, error = %e, "node-tunnel: MQTT bridge accept failed");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let handle = handle.clone();
        let node_id = node_id.clone();
        tokio::spawn(async move {
            let mut stream = match handle.open_stream(Some(STREAM_TAG_MQTT)).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(
                        %node_id,
                        error = %e,
                        "node-tunnel: cannot open an MQTT stream; dropping the local client"
                    );
                    return;
                }
            };
            let mut tcp = tcp.compat();
            tracing::debug!(%node_id, %peer, "node-tunnel: local MQTT client bridged");
            let _ = copy_bidirectional(&mut stream, &mut tcp, PIPE_IDLE_TIMEOUT).await;
        });
    }
}
