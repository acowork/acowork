//! The Node's Gateway link: a pair of **stable local bridge ports** in front
//! of a swappable upstream — plain TCP to a directly-reached Gateway, or the
//! ADR-134 reverse tunnel through the relay.
//!
//! Why a bridge at all: a Runtime is spawned once and dials the endpoints it
//! was handed for its whole life (`--gateway-host` / `--mqtt-port`,
//! `--gateway-http-base`), and the Node's own MQTT client keeps re-dialling
//! the address it was configured with. Handing those the Gateway's own
//! address (`192.168.x.y:19875`) freezes the machine's data path at spawn
//! time: a Wi-Fi change, a new DHCP lease, or a LAN → relay switch strands
//! it — and re-pointing it used to mean restarting the Node, which takes
//! every Runtime it hosts (and their in-progress turns) down with it.
//!
//! With the bridge in front, the dialled port never changes: only the
//! *upstream* does ([`GatewayLinkHandle::set_upstream`], ADR-136), and each
//! client picks the new path up on its next dial.
//!
//! Lives in `adapter/` (transport I/O). Which upstream a Node starts with
//! and when it changes is decided above (control plane,
//! `PATCH /node/gateway`).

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

use acowork_core::node_tunnel::proto::{
    ControlFrame, PROTO_VERSION, encode_pubkey, read_control_frame_known, sign_nonce,
    write_control_frame,
};
use acowork_core::node_tunnel::tuning::yamux_config;
use acowork_core::relay::driver::{YamuxDriverHandle, copy_bidirectional, spawn_driver};
use acowork_core::relay::ws_stream::WsByteStream;
use acowork_core::relay::{
    PIPE_IDLE_TIMEOUT, STREAM_TAG_GATEWAY_HTTP, STREAM_TAG_HTTP, STREAM_TAG_MQTT, TEARDOWN_GRACE,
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
        match TcpListener::bind(std::net::SocketAddr::from(([127, 0, 0, 1], port))).await {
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
    TcpListener::bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0))).await
}

/// The Gateway path the caller wants the bridge to follow (ADR-136).
///
/// A Node is born with one of these (`--gateway` / `--gateway-tunnel`) and
/// can be handed another at run time: the same Gateway reached another way
/// is one Gateway, so its identity bucket and every Runtime it hosts stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayUpstream {
    /// The Gateway is directly reachable (loopback / LAN): plain TCP. The
    /// host is resolved per connection, so a hostname follows a network
    /// change on its own. Both Gateway listeners are named explicitly —
    /// the shipped pairing puts HTTP at `mqtt + 1`, but an operator who
    /// moved it (`--gateway-http`) gets that port, never a guess.
    Direct {
        host: String,
        mqtt_port: u16,
        http_port: u16,
    },
    /// ADR-134 reverse tunnel through the relay (`ws://` / `wss://`).
    Tunnel { url: String },
}

/// What the bridge accept loops forward to *right now*.
#[derive(Clone)]
enum LiveUpstream {
    /// No path (between tunnel dials, or before the first one): local
    /// clients are dropped and retry on their own schedule.
    Down,
    Direct {
        host: String,
        mqtt_port: u16,
        http_port: u16,
    },
    Tunnel {
        driver: YamuxDriverHandle,
    },
}

/// Which of the two stable bridge listeners a connection arrived on.
#[derive(Clone, Copy)]
enum BridgeSide {
    Mqtt,
    GatewayHttp,
}

impl BridgeSide {
    /// Yamux stream tag (ADR-134) for the tunnel upstream.
    fn tag(self) -> u8 {
        match self {
            Self::Mqtt => STREAM_TAG_MQTT,
            Self::GatewayHttp => STREAM_TAG_GATEWAY_HTTP,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Mqtt => "mqtt",
            Self::GatewayHttp => "gateway-http",
        }
    }

    /// Gateway port this side dials on a direct upstream.
    fn port(self, mqtt_port: u16, http_port: u16) -> u16 {
        match self {
            Self::Mqtt => mqtt_port,
            Self::GatewayHttp => http_port,
        }
    }
}

/// Live handle for the Gateway link (stable bridge ports + upstream switch).
#[derive(Clone)]
pub struct GatewayLinkHandle {
    /// Loopback MQTT bridge the Node MQTT client — and every Runtime it
    /// spawns — dials (`127.0.0.1:{port}`). Bound once for the link's
    /// lifetime so a reconnect, a Node restart and an upstream swap all
    /// keep the same port.
    pub mqtt_bridge_port: Arc<Mutex<Option<u16>>>,
    /// Loopback HTTP bridge the Runtimes' `--gateway-http-base` points at
    /// (ADR-134). Every local TCP connection becomes one
    /// `STREAM_TAG_GATEWAY_HTTP` stream to the Gateway's main HTTP
    /// listener, or a plain TCP connection when the upstream is direct.
    pub gateway_http_bridge_port: Arc<Mutex<Option<u16>>>,
    /// `(generation, upstream)`: every re-point is a new generation, and the
    /// generation — not the value — is what tells a live tunnel session that
    /// it is stale. Asking again for the upstream the link is already on is a
    /// deliberate re-dial, not a no-op: the caller may be reacting to a
    /// session that is sitting in backoff against a dead socket, and an
    /// `A → B → A` flap must not read as "nothing happened".
    upstream_tx: watch::Sender<(u64, GatewayUpstream)>,
    shutdown_tx: watch::Sender<bool>,
    task: Arc<JoinHandle<()>>,
}

impl GatewayLinkHandle {
    /// Follow a new Gateway path without touching the bridge ports (ADR-136).
    ///
    /// The caller is the party that knows the new address (the Desktop, over
    /// `PATCH /node/gateway`); on the Node side this swaps the upstream and
    /// lets every client reconnect on its own.
    pub fn set_upstream(&self, upstream: GatewayUpstream) {
        self.upstream_tx.send_modify(|(generation, current)| {
            *generation = generation.wrapping_add(1);
            *current = upstream;
        });
    }

    /// Stop the supervisor and release the bridge ports.
    pub fn abort(&self) {
        let _ = self.shutdown_tx.send(true);
        self.task.abort();
    }
}

/// Spawn the Gateway link supervisor.
///
/// `credentials` is the Node's live CONNECT-credential slot (same Arc the
/// MQTT client uses): `Hello.credential` is read from it on every dial, so
/// the Gateway admits the one-time enrollment token on first boot and the
/// node token after the enroll reply swaps the slot.
///
/// `ports_file` is where the two stable bridge ports (`MQTT`, `Gateway
/// HTTP`) are persisted so a Node restart reuses them (ADR-134).
pub fn spawn_gateway_link(
    node_id: String,
    signing_key: SigningKey,
    proxy_port: u16,
    credentials: Arc<AsyncMutex<Option<String>>>,
    ports_file: PathBuf,
    initial: GatewayUpstream,
) -> GatewayLinkHandle {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (upstream_tx, upstream_rx) = watch::channel((0u64, initial));
    let mqtt_bridge_port = Arc::new(Mutex::new(None));
    let gateway_http_bridge_port = Arc::new(Mutex::new(None));
    let mqtt_port_cell = mqtt_bridge_port.clone();
    let http_port_cell = gateway_http_bridge_port.clone();
    let task = tokio::spawn(async move {
        supervise(
            node_id,
            signing_key,
            proxy_port,
            mqtt_port_cell,
            http_port_cell,
            ports_file,
            credentials,
            upstream_rx,
            shutdown_rx,
        )
        .await;
    });
    GatewayLinkHandle {
        mqtt_bridge_port,
        gateway_http_bridge_port,
        upstream_tx,
        shutdown_tx,
        task: Arc::new(task),
    }
}

#[allow(clippy::too_many_arguments)] // flat supervisor wiring; a struct here is boilerplate
async fn supervise(
    node_id: String,
    signing_key: SigningKey,
    proxy_port: u16,
    mqtt_bridge_port: Arc<Mutex<Option<u16>>>,
    gateway_http_bridge_port: Arc<Mutex<Option<u16>>>,
    ports_file: PathBuf,
    credentials: Arc<AsyncMutex<Option<String>>>,
    mut upstream_rx: watch::Receiver<(u64, GatewayUpstream)>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let persisted = load_bridge_ports(&ports_file);

    // Stable bridge listeners for the whole link life — ports must not
    // change across tunnel reconnects (ADR-134 review fix), across a Node
    // restart (persisted) or across an upstream swap (ADR-136), so
    // surviving Runtimes and re-adopted orphans keep the endpoint they were
    // spawned with.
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

    let live = Arc::new(Mutex::new(LiveUpstream::Down));
    // The accept loops belong to the LINK, not to an upstream session:
    // that is what lets the path change underneath a live Runtime.
    let mqtt_accept = tokio::spawn(bridge_listener(
        mqtt_listener,
        BridgeSide::Mqtt,
        node_id.clone(),
        live.clone(),
    ));
    let http_accept = tokio::spawn(bridge_listener(
        gateway_http_listener,
        BridgeSide::GatewayHttp,
        node_id.clone(),
        live.clone(),
    ));

    let mut backoff = BACKOFF_MIN_SECS;
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let (generation, upstream) = upstream_rx.borrow_and_update().clone();
        match upstream.clone() {
            GatewayUpstream::Direct {
                host,
                mqtt_port,
                http_port,
            } => {
                tracing::info!(
                    %node_id,
                    %host,
                    mqtt_port,
                    http_port,
                    "gateway link: dialling the Gateway directly"
                );
                *live.lock() = LiveUpstream::Direct {
                    host,
                    mqtt_port,
                    http_port,
                };
                backoff = BACKOFF_MIN_SECS;
                // Nothing to supervise on a direct path — it is dialled per
                // connection. Wait for the next upstream or a shutdown.
                tokio::select! {
                    _ = upstream_rx.changed() => {}
                    _ = shutdown_rx.changed() => {}
                }
            }
            GatewayUpstream::Tunnel { url } => {
                tracing::info!(%node_id, %url, "gateway link: dialling the reverse tunnel");
                match run_session(
                    &url,
                    &node_id,
                    &signing_key,
                    proxy_port,
                    &live,
                    &credentials,
                    &mut upstream_rx,
                    &mut shutdown_rx,
                )
                .await
                {
                    Ok(()) => {
                        tracing::info!(%node_id, "node-tunnel session ended; re-dialling");
                        backoff = BACKOFF_MIN_SECS;
                    }
                    Err(e) => {
                        tracing::warn!(%node_id, error = %e, backoff_s = backoff, "node-tunnel failed");
                    }
                }
                // Keep the bridge ports published — rumqttc and the Runtimes
                // re-dial the same ports.
                *live.lock() = LiveUpstream::Down;
                // A re-point mid-session must be followed at once, not after
                // the backoff this (now stale) tunnel had earned. The
                // generation is what counts: re-asking for the same upstream
                // is a deliberate re-dial.
                let stale = upstream_rx.borrow().0 != generation;
                if stale {
                    backoff = BACKOFF_MIN_SECS;
                    continue;
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => {}
                    _ = upstream_rx.changed() => {
                        backoff = BACKOFF_MIN_SECS;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(backoff)) => {
                        backoff = (backoff.saturating_mul(2)).min(BACKOFF_MAX_SECS);
                    }
                }
            }
        }
    }
    mqtt_accept.abort();
    http_accept.abort();
    *live.lock() = LiveUpstream::Down;
    *mqtt_bridge_port.lock() = None;
    *gateway_http_bridge_port.lock() = None;
}

/// Permanent accept loop for one stable bridge port: every local client —
/// the Node's MQTT client, a Runtime's MQTT reconnect, a Runtime's Gateway
/// HTTP callback — becomes one connection forwarded to whatever the link's
/// upstream is *at that moment*.
async fn bridge_listener(
    listener: TcpListener,
    side: BridgeSide,
    node_id: String,
    live: Arc<Mutex<LiveUpstream>>,
) {
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(
                    %node_id,
                    bridge = side.name(),
                    error = %e,
                    "node-tunnel: local bridge accept failed"
                );
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let upstream = live.lock().clone();
        let node_id = node_id.clone();
        tokio::spawn(async move {
            match upstream {
                LiveUpstream::Down => {
                    // No path: dropping the client is the retry signal —
                    // rumqttc and the Runtime's HTTP client both reconnect.
                    tracing::debug!(
                        %node_id,
                        %peer,
                        bridge = side.name(),
                        "gateway link: no upstream; dropping local client"
                    );
                }
                LiveUpstream::Direct {
                    host,
                    mqtt_port,
                    http_port,
                } => {
                    let port = side.port(mqtt_port, http_port);
                    match TcpStream::connect((host.as_str(), port)).await {
                        Ok(remote) => {
                            let mut local = tcp.compat();
                            let mut remote = remote.compat();
                            let _ = copy_bidirectional(&mut local, &mut remote, PIPE_IDLE_TIMEOUT)
                                .await;
                        }
                        Err(e) => tracing::warn!(
                            %node_id,
                            %peer,
                            bridge = side.name(),
                            %host,
                            port,
                            error = %e,
                            "gateway link: cannot reach the Gateway; dropping local client"
                        ),
                    }
                }
                LiveUpstream::Tunnel { driver } => {
                    match driver.open_stream(Some(side.tag())).await {
                        Ok(mut stream) => {
                            let mut local = tcp.compat();
                            tracing::debug!(%node_id, %peer, bridge = side.name(), "node-tunnel: local client bridged");
                            let _ = copy_bidirectional(&mut stream, &mut local, PIPE_IDLE_TIMEOUT)
                                .await;
                        }
                        Err(e) => tracing::warn!(
                            %node_id,
                            bridge = side.name(),
                            error = %e,
                            "node-tunnel: cannot open a bridge stream; dropping the local client"
                        ),
                    }
                }
            }
        });
    }
}

/// One tunnel session: dial, handshake, then serve until the session dies,
/// the upstream is swapped, or the link shuts down.
#[allow(clippy::too_many_arguments)] // flat session wiring; a struct here is boilerplate
async fn run_session(
    tunnel_url: &str,
    node_id: &str,
    signing_key: &SigningKey,
    proxy_port: u16,
    live: &Arc<Mutex<LiveUpstream>>,
    credentials: &AsyncMutex<Option<String>>,
    upstream_rx: &mut watch::Receiver<(u64, GatewayUpstream)>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let (ws, _) = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async(tunnel_url),
    )
    .await
    .map_err(|_| "connect timeout".to_string())?
    .map_err(|e| format!("ws connect: {e}"))?;

    let io = WsByteStream::tungstenite(ws);
    let (handle, mut inbound, driver_task) =
        spawn_driver(io, yamux_config(), yamux::Mode::Client, 64);
    let mut driver_task = driver_task;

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

    // From here the bridge forwards through THIS session — until the session
    // ends (the supervisor clears the upstream) or a swap replaces it.
    *live.lock() = LiveUpstream::Tunnel {
        driver: handle.clone(),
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

    let http_target = std::net::SocketAddr::from(([127, 0, 0, 1], proxy_port));
    let mut inbound_task = tokio::spawn(async move {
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
                            let _ =
                                copy_bidirectional(&mut stream, &mut tcp, PIPE_IDLE_TIMEOUT).await;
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

    let mut ctrl_task = ctrl_task;
    tokio::select! {
        _ = shutdown_rx.changed() => {}
        _ = upstream_rx.changed() => {}
        _ = &mut driver_task => {}
        _ = &mut ctrl_task => {}
        _ = &mut inbound_task => {}
    }
    // The listeners outlive the session, so nothing may be left holding a
    // handle to the dead driver.
    ctrl_task.abort();
    inbound_task.abort();
    driver_task.abort();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    // The bridge's own I/O is futures-based (`copy_bidirectional` over
    // `Compat` streams); the tests drive plain tokio sockets.
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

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

    /// A fake Gateway listener that answers every connection with `byte`.
    async fn echo_gateway(byte: u8) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut tcp, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 1];
                    while tcp.read_exact(&mut buf).await.is_ok() {
                        let _ = tcp.write_all(&[byte]).await;
                    }
                });
            }
        });
        port
    }

    /// Round-trip one byte through the MQTT bridge port.
    async fn ping_bridge(port: u16) -> Option<u8> {
        let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        tcp.write_all(b"!").await.ok()?;
        let mut buf = [0u8; 1];
        tcp.read_exact(&mut buf).await.ok()?;
        Some(buf[0])
    }

    async fn wait_for_bridge_port(handle: &GatewayLinkHandle) -> u16 {
        for _ in 0..100 {
            if let Some(port) = *handle.mqtt_bridge_port.lock() {
                return port;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("bridge port never came up");
    }

    async fn wait_for_http_bridge_port(handle: &GatewayLinkHandle) -> u16 {
        for _ in 0..100 {
            if let Some(port) = *handle.gateway_http_bridge_port.lock() {
                return port;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("gateway-http bridge port never came up");
    }

    /// Ping `port` until the bridge answers from the expected upstream — the
    /// supervisor publishes the ports before it applies the first upstream.
    async fn ping_bridge_until(port: u16, expected: u8) -> Option<u8> {
        let mut seen = None;
        for _ in 0..100 {
            seen = ping_bridge(port).await;
            if seen == Some(expected) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        seen
    }

    /// ADR-136: the bridge forwards to the upstream that is current *now*,
    /// and a swap re-points new connections without moving the bridge port —
    /// that is what lets a running Runtime and the Node's own MQTT client
    /// follow a LAN → relay switch instead of being restarted. Each bridge
    /// side dials the port its upstream names: the Gateway HTTP listener is
    /// not assumed to sit at `mqtt + 1`.
    #[tokio::test]
    async fn a_swap_re_points_the_same_bridge_port() {
        let gw_a = echo_gateway(b'A').await;
        let gw_b = echo_gateway(b'B').await;

        let dir = tempfile::tempdir().unwrap();
        let link = spawn_gateway_link(
            "node-swap-test".into(),
            SigningKey::from_bytes(&[7u8; 32]),
            19900,
            Arc::new(AsyncMutex::new(None)),
            dir.path().join("tunnel_bridge_ports.json"),
            // Deliberately crossed: MQTT → A and HTTP → B, neither the
            // `mqtt + 1` pairing nor the same port on both sides.
            GatewayUpstream::Direct {
                host: "127.0.0.1".into(),
                mqtt_port: gw_a,
                http_port: gw_b,
            },
        );
        let mqtt_bridge = wait_for_bridge_port(&link).await;
        let http_bridge = wait_for_http_bridge_port(&link).await;
        assert_eq!(ping_bridge_until(mqtt_bridge, b'A').await, Some(b'A'));
        assert_eq!(
            ping_bridge_until(http_bridge, b'B').await,
            Some(b'B'),
            "the Gateway HTTP bridge must dial the upstream's HTTP port, not mqtt + 1"
        );

        link.set_upstream(GatewayUpstream::Direct {
            host: "127.0.0.1".into(),
            mqtt_port: gw_b,
            http_port: gw_a,
        });
        // The supervisor publishes the new upstream on its own task.
        assert_eq!(
            ping_bridge_until(mqtt_bridge, b'B').await,
            Some(b'B'),
            "the same bridge port must follow the swap"
        );
        assert_eq!(ping_bridge_until(http_bridge, b'A').await, Some(b'A'));

        link.abort();
    }
}
