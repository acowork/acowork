//! Outbound WS dial + yamux Client + stream fan-in (ADR-134).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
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
use acowork_core::relay::{
    PIPE_IDLE_TIMEOUT, STREAM_TAG_GATEWAY_HTTP, STREAM_TAG_HTTP, STREAM_TAG_MQTT,
    TEARDOWN_GRACE,
};

const BACKOFF_MIN_SECS: u64 = 1;
const BACKOFF_MAX_SECS: u64 = 60;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Fallback Ping interval when Ok omits / zeros keepalive_s.
const DEFAULT_KEEPALIVE_S: u64 = 20;

/// Stable local bridge ports persisted across Node restarts (ADR-134).
///
/// Both bridge listeners must keep their ports for as long as the
/// machine's Runtimes live: re-adoption (ADR-055 §6.19) recognises this
/// node's Runtimes by the `--mqtt-port` they were spawned with, and a
/// surviving Runtime keeps dialling the ports it was handed. Persisted
/// under `{home}/tunnel_bridge_ports.json` and preferred on the next
/// start; a port that cannot be re-bound falls back to an ephemeral one
/// and rewrites the file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PersistedBridgePorts {
    #[serde(default)]
    mqtt_bridge_port: Option<u16>,
    #[serde(default)]
    gateway_http_bridge_port: Option<u16>,
}

fn load_bridge_ports(path: &Path) -> PersistedBridgePorts {
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(ports) => ports,
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "node-tunnel: ignoring unreadable bridge port file"
                );
                PersistedBridgePorts::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => PersistedBridgePorts::default(),
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "node-tunnel: cannot read bridge port file"
            );
            PersistedBridgePorts::default()
        }
    }
}

fn save_bridge_ports(path: &Path, ports: &PersistedBridgePorts) {
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        tracing::warn!(
            path = %path.display(),
            error = %e,
            "node-tunnel: cannot create bridge port file directory"
        );
        return;
    }
    let bytes = match serde_json::to_vec_pretty(ports) {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!(error = %e, "node-tunnel: cannot encode bridge ports");
            return;
        }
    };
    // Write a sibling temp file and rename over the target: a crash mid-write
    // must not truncate the file, because a lost or corrupt file falls back to
    // ephemeral ports and breaks re-adoption of running Runtimes (ADR-055
    // §6.19). Same directory keeps the rename on one volume.
    let tmp = path.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&tmp, &bytes) {
        tracing::warn!(
            path = %tmp.display(),
            error = %e,
            "node-tunnel: cannot write bridge port temp file"
        );
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        tracing::warn!(
            path = %path.display(),
            error = %e,
            "node-tunnel: cannot replace bridge port file"
        );
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Bind a loopback bridge listener, preferring the persisted port so a
/// Node restart preserves what its Runtimes dial — an ephemeral listener
/// is the fallback when the old port was taken by another process.
async fn bind_bridge_listener(
    preferred: Option<u16>,
    bridge: &'static str,
    node_id: &str,
) -> std::io::Result<TcpListener> {
    if let Some(port) = preferred.filter(|p| *p != 0) {
        match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await {
            Ok(l) => return Ok(l),
            Err(e) => {
                tracing::warn!(
                    %node_id,
                    bridge,
                    port,
                    error = %e,
                    "node-tunnel: bridge port busy; falling back to an ephemeral port"
                );
            }
        }
    }
    TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await
}

/// Live handle for the tunnel supervisor (local bridge ports + shutdown).
pub struct NodeTunnelHandle {
    /// Loopback MQTT bridge the Node MQTT client should dial
    /// (`127.0.0.1:{port}`). Bound once for the supervisor lifetime so
    /// reconnects keep the same port (rumqttc can re-dial without a
    /// process restart).
    pub mqtt_bridge_port: Arc<Mutex<Option<u16>>>,
    /// Loopback HTTP bridge the Runtimes' `--gateway-http-base` points at
    /// (ADR-134). Every local TCP connection opens one
    /// `STREAM_TAG_GATEWAY_HTTP` stream to the Gateway's main HTTP
    /// listener.
    pub gateway_http_bridge_port: Arc<Mutex<Option<u16>>>,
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
///
/// `ports_file` is where the two stable bridge ports (`MQTT`, `Gateway
/// HTTP`) are persisted so a Node restart reuses them (ADR-134).
pub fn spawn_node_tunnel(
    tunnel_url: String,
    node_id: String,
    signing_key: SigningKey,
    proxy_port: u16,
    credentials: Arc<AsyncMutex<Option<String>>>,
    ports_file: PathBuf,
) -> NodeTunnelHandle {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mqtt_bridge_port = Arc::new(Mutex::new(None));
    let gateway_http_bridge_port = Arc::new(Mutex::new(None));
    let mqtt_port_cell = mqtt_bridge_port.clone();
    let http_port_cell = gateway_http_bridge_port.clone();
    let task = tokio::spawn(async move {
        supervise(
            tunnel_url,
            node_id,
            signing_key,
            proxy_port,
            mqtt_port_cell,
            http_port_cell,
            ports_file,
            credentials,
            shutdown_rx,
        )
        .await;
    });
    NodeTunnelHandle {
        mqtt_bridge_port,
        gateway_http_bridge_port,
        shutdown_tx,
        task,
    }
}

#[allow(clippy::too_many_arguments)] // flat supervisor wiring; a struct here is boilerplate
async fn supervise(
    tunnel_url: String,
    node_id: String,
    signing_key: SigningKey,
    proxy_port: u16,
    mqtt_bridge_port: Arc<Mutex<Option<u16>>>,
    gateway_http_bridge_port: Arc<Mutex<Option<u16>>>,
    ports_file: PathBuf,
    credentials: Arc<AsyncMutex<Option<String>>>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let persisted = load_bridge_ports(&ports_file);

    // Stable bridge listeners for the whole supervisor life — ports
    // must not change across tunnel reconnects (ADR-134 review fix) nor
    // across a Node restart (persisted), so surviving Runtimes and
    // re-adopted orphans keep matching the endpoint they were spawned
    // with.
    let mqtt_listener =
        match bind_bridge_listener(persisted.mqtt_bridge_port, "mqtt", &node_id).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!(%node_id, error = %e, "node-tunnel: MQTT bridge bind failed");
                return;
            }
        };
    let gateway_http_listener = match bind_bridge_listener(
        persisted.gateway_http_bridge_port,
        "gateway-http",
        &node_id,
    )
    .await
    {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(%node_id, error = %e, "node-tunnel: Gateway HTTP bridge bind failed");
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
    let http_bridge_port = match gateway_http_listener.local_addr() {
        Ok(a) => a.port(),
        Err(e) => {
            tracing::error!(%node_id, error = %e, "node-tunnel: Gateway HTTP bridge addr failed");
            return;
        }
    };
    let current = PersistedBridgePorts {
        mqtt_bridge_port: Some(bridge_port),
        gateway_http_bridge_port: Some(http_bridge_port),
    };
    if current != persisted {
        save_bridge_ports(&ports_file, &current);
    }
    *mqtt_bridge_port.lock() = Some(bridge_port);
    *gateway_http_bridge_port.lock() = Some(http_bridge_port);
    tracing::info!(
        %node_id,
        bridge_port,
        http_bridge_port,
        "node-tunnel local bridges listening (stable)"
    );
    let mqtt_listener = Arc::new(mqtt_listener);
    let gateway_http_listener = Arc::new(gateway_http_listener);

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
            gateway_http_listener.clone(),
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
        // Keep the bridge ports published — rumqttc and the Runtimes
        // re-dial the same ports.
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
    *gateway_http_bridge_port.lock() = None;
}

#[allow(clippy::too_many_arguments)] // flat session wiring; a struct here is boilerplate
async fn run_once(
    tunnel_url: &str,
    node_id: &str,
    signing_key: &SigningKey,
    proxy_port: u16,
    mqtt_listener: Arc<TcpListener>,
    gateway_http_listener: Arc<TcpListener>,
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
                    // The Gateway never opens an MQTT or Gateway-HTTP
                    // stream (ADR-134: both are Node-opened) and has no
                    // other data direction toward us — anything else is
                    // a protocol error.
                    tracing::warn!(tag = other, "node-tunnel: unexpected inbound stream tag");
                    let _ = stream.close().await;
                }
            }
        }
    });

    // MQTT bridge (ADR-134 §5.1): every local MQTT connection the Node's
    // client makes — including each reconnect — gets its own stream, opened
    // from this side because this side is the one that knows it exists.
    let mut bridge_task = tokio::spawn(bridge_local(
        handle.clone(),
        mqtt_listener.clone(),
        node_id.to_string(),
        STREAM_TAG_MQTT,
        "mqtt",
    ));
    // Gateway HTTP bridge (ADR-134): Runtimes' HTTP callbacks dial the
    // local bridge and each connection becomes one
    // `STREAM_TAG_GATEWAY_HTTP` stream to the Gateway's main HTTP
    // listener — the tunnel's answer to a Gateway address the public
    // internet cannot reach.
    let mut gateway_http_bridge_task = tokio::spawn(bridge_local(
        handle.clone(),
        gateway_http_listener.clone(),
        node_id.to_string(),
        STREAM_TAG_GATEWAY_HTTP,
        "gateway-http",
    ));

    tokio::select! {
        _ = shutdown_rx.changed() => {}
        _ = driver_task => {}
        _ = ctrl_task => {}
        _ = inbound_task => {}
        _ = &mut bridge_task => {}
        _ = &mut gateway_http_bridge_task => {}
    }
    // The listeners outlive the session (bound once per supervisor), so
    // detached accept loops would keep competing for the next session's
    // connections with a handle that is already dead.
    bridge_task.abort();
    gateway_http_bridge_task.abort();
    Ok(())
}

/// Accept loopback connections on a **stable** bridge listener and give
/// each one its own Node-opened tunnel stream tagged `tag`.
///
/// The Gateway no longer guesses when a connection is wanted: a client
/// dial (first connect, reconnect, second client) is exactly one stream,
/// and a client disconnect is exactly that stream ending.
/// `STREAM_TAG_MQTT` bridges MQTT clients to the Gateway broker;
/// `STREAM_TAG_GATEWAY_HTTP` bridges HTTP callbacks to the Gateway's main
/// HTTP listener (ADR-134).
async fn bridge_local(
    handle: acowork_core::relay::driver::YamuxDriverHandle,
    listener: Arc<TcpListener>,
    node_id: String,
    tag: u8,
    bridge: &'static str,
) {
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(
                    %node_id,
                    bridge,
                    error = %e,
                    "node-tunnel: local bridge accept failed"
                );
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let handle = handle.clone();
        let node_id = node_id.clone();
        tokio::spawn(async move {
            let mut stream = match handle.open_stream(Some(tag)).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(
                        %node_id,
                        bridge,
                        error = %e,
                        "node-tunnel: cannot open a bridge stream; dropping the local client"
                    );
                    return;
                }
            };
            let mut tcp = tcp.compat();
            tracing::debug!(%node_id, %peer, bridge, "node-tunnel: local client bridged");
            let _ = copy_bidirectional(&mut stream, &mut tcp, PIPE_IDLE_TIMEOUT).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_ports_round_trip_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tunnel_bridge_ports.json");
        assert_eq!(load_bridge_ports(&path), PersistedBridgePorts::default());
        let ports = PersistedBridgePorts {
            mqtt_bridge_port: Some(41001),
            gateway_http_bridge_port: Some(41002),
        };
        save_bridge_ports(&path, &ports);
        assert_eq!(load_bridge_ports(&path), ports);
        // A rewrite replaces the file atomically and leaves no temp behind.
        let updated = PersistedBridgePorts {
            mqtt_bridge_port: Some(42001),
            gateway_http_bridge_port: Some(42002),
        };
        save_bridge_ports(&path, &updated);
        assert_eq!(load_bridge_ports(&path), updated);
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn corrupt_bridge_ports_file_falls_back_to_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tunnel_bridge_ports.json");
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(load_bridge_ports(&path), PersistedBridgePorts::default());
    }
}
