//! LSP Relay process supervisor — monitors the node-local LSP Relay
//! child process via SSE, detects failures, and restarts with
//! exponential backoff (ADR-055 §6.7 node-local sidecar).
//!
//! Migrated from the Gateway's `lifecycle/lsp_relay_supervisor.rs`
//! (the tested template — SSE heartbeat, crash recovery) with these
//! changes:
//! - `SharedState` re-based onto [`crate::state::SharedNodeState`];
//! - the parent-health probe retargeted from the Gateway `/health` to
//!   the Node `/health` (the relay CLI arg keeps its historical name);
//! - every ready/unavailable transition now PUBLISHES the retained
//!   `acowork/nodes/{node_id}/lsps` (AvailableLsps) + sidecar status
//!   topic — the Gateway version left this as `TODO(sidecar-mqtt)`.
//! - ADR-091 §5.6: a configuration change (custom server added / edited /
//!   removed) is propagated by an explicit restart request on an mpsc
//!   channel. The relay has no hot reload (`OnceLock`, one load per
//!   process), so the only way a registry write reaches it is a process
//!   restart — debounced, because one UI submit can be several writes, and
//!   reported to the caller as `willRestart` because it drops the editors'
//!   LSP Websockets.
//! - ADR-091 §5.8: the ready transition kicks off an install-state
//!   convergence (the relay probes, the Node writes the runtime file).
//!
//! See ADR-019 for the supervisor design rationale.

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::time::sleep;

use acowork_core::health::supervisor_defaults;
use acowork_core::supervisor::{
    HeartbeatStatus, HeartbeatWatchdog, RestartHistory, SseFrame, backoff_with_jitter,
    parse_sse_frame,
};

use crate::middleware::domain::lsp_registry::SharedLspRegistry;
use crate::state::{SharedNodeState};
use crate::model::lsp_relay::LspRelayRestartRequest;
use tokio::sync::mpsc;

use super::lsp_relay::{
    check_lsp_relay_health, kill_lsp_relay, spawn_lsp_relay,
};

/// §5.6-1: restart requests arriving within this window collapse into a
/// single relay restart (one form submit is add + set-args + install).
const RESTART_DEBOUNCE: Duration = Duration::from_millis(1_000);

/// Upper bound on the collapse window — a UI that keeps writing must not be
/// able to postpone the restart indefinitely.
const RESTART_DEBOUNCE_MAX: Duration = Duration::from_millis(3_000);

/// Shared HTTP client for LSP Relay supervisor REST calls
/// (short-lived `/health`, `/events` probe, …). Reusing a single
/// `reqwest::Client` gives us connection pooling across the
/// supervisor's many probe calls.
pub(crate) fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .connect_timeout(std::time::Duration::from_secs(5))
            .build()
            .expect("Failed to build LSP Relay supervisor HTTP client")
    })
}

/// Shared HTTP client for the LSP Relay `/events` SSE stream.
///
/// SSE connections are held open for hours/days, so this client
/// deliberately sets only `connect_timeout` (for the initial TCP
/// handshake) and leaves the per-request timeout unset — the
/// heartbeat watchdog is the liveness bound, not reqwest.
pub(crate) fn sse_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .build()
            .expect("Failed to build LSP Relay SSE HTTP client")
    })
}

/// Connect / reconnect backoff bounds. The SSE client itself is
/// built via `expect` in `sse_http_client`, so this constant is
/// only referenced by the unit tests below (asserted for sanity).
/// `#[allow(dead_code)]` suppresses the lib-only dead-code warning.
#[allow(dead_code)]
const RECONNECT_MAX: Duration = Duration::from_secs(30);

/// Configuration for the LSP Relay supervisor (node-local, ADR-055 §6.7).
#[derive(Clone)]
pub struct LspRelaySupervisorConfig {
    /// Node data directory (for the relay log file).
    pub data_dir: std::path::PathBuf,
    /// Port the relay listens on.
    pub port: u16,
    /// Node health URL passed to the relay as `--gateway-health-url`
    /// (self-exit watchdog target — the parent is now the Node).
    pub health_url: String,
    /// This node's id — the retained `lsps` topic is per-node.
    pub node_id: String,
    /// Advertise host used to build the published endpoint
    /// (`http://{advertise_host}:{port}` — ADR-055 §6.3, so remote
    /// Runtimes and the Desktop reach the relay on THIS node).
    pub advertise_host: String,
    /// ADR-089 D1: the address the relay binds AND the address the
    /// supervisor's health/SSE probes target — always the same value
    /// (loopback by default, `advertise_host` behind the
    /// `expose_lsp_relay` escape hatch). Computed once via
    /// [`super::lsp_relay::relay_bind_host`] at construction so spawn
    /// and probe can never diverge (the §2.2 disappearing-node bug).
    pub bind_host: String,
    /// ADR-091 D16: the two directories the relay child is told about —
    /// `{node_home}` for the runtime registry, the resource dir for the
    /// preset + install scripts. Injected explicitly on the spawn command
    /// instead of relying on inherited env.
    pub dirs: super::lsp_relay::LspRelayDirs,
    /// The registry to converge after every ready transition (§5.8 a).
    pub lsp_registry: SharedLspRegistry,
}

/// Publish the retained node-local LSP state through the process-wide
/// dispatcher (ADR-055 §6.7): `acowork/nodes/{node_id}/lsps`
/// (AvailableLsps) + sidecar status topic. Called on every
/// ready/unavailable transition. Best-effort — a failed publish is
/// logged, never fatal (the next transition or node re-bootstrap
/// re-asserts it).
async fn publish_lsps_state(cfg: &LspRelaySupervisorConfig, ready: bool) {
    let _ = crate::middleware::domain::sidecar::publish_lsps_state_shared(
        cfg.node_id.clone(),
        cfg.advertise_host.clone(),
        cfg.port,
        ready,
    )
    .await;
}

/// Full node-local sidecar lifecycle: attach-or-spawn the relay
/// (migrated from the Gateway's startup block), reap the child, and
/// supervise via SSE. Runs until the relay is intentionally removed or
/// the node process exits.
///
/// `restart_rx` is the config-restart channel (ADR-091 §5.6): the write
/// routes hand the supervisor a request instead of touching the process
/// table themselves.
pub fn start_lsp_relay_supervisor(
    cfg: LspRelaySupervisorConfig,
    state: SharedNodeState,
    restart_rx: mpsc::UnboundedReceiver<LspRelayRestartRequest>,
) {
    let port = cfg.port;
    tokio::spawn(async move {
        // ── Initial attach-or-spawn (ADR-055 §6.7, §6.11 local node) ──
        {
            if let Some(health) = check_lsp_relay_health(&cfg.bind_host, port).await {
                let relay_state = super::lsp_relay::attach_existing_lsp_relay(port, Some(health));
                let relay_ready = relay_state.ready;
                tracing::info!(
                    port = relay_state.port,
                    ready = relay_ready,
                    "Reusing existing LSP Relay process"
                );
                state.write().await.lsp_relay_process = Some(relay_state);
                publish_lsps_state(&cfg, relay_ready).await;
            } else {
                match spawn_lsp_relay(&cfg.data_dir, port, &cfg.health_url, &cfg.bind_host, &cfg.dirs)
                    .await
                {
                    Ok((relay_state, child)) => {
                        let child_pid = relay_state.pid;
                        tracing::info!(
                            pid = relay_state.pid,
                            port = relay_state.port,
                            "LSP Relay process spawned"
                        );
                        state.write().await.lsp_relay_process = Some(relay_state);
                        let state_for_reaper = state.clone();
                        // Reaper: clear the state only if the PID is
                        // still ours (same contract as the Gateway).
                        tokio::spawn(async move {
                            let mut child = child;
                            let exit_status = child.wait().await;
                            tracing::warn!(
                                pid = child_pid,
                                exit_status = ?exit_status,
                                "LSP Relay process exited"
                            );
                            let mut s = state_for_reaper.write().await;
                            let still_ours = s
                                .lsp_relay_process
                                .as_ref()
                                .map(|eps| eps.pid == child_pid)
                                .unwrap_or(false);
                            if still_ours {
                                s.lsp_relay_process = None;
                            }
                        });
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "Failed to spawn LSP Relay (codebase tooling will be unavailable)"
                        );
                        // Clear any stale retained state from a previous
                        // run so consumers see "unavailable".
                        publish_lsps_state(&cfg, false).await;
                    }
                }
            }
        }
        run_supervisor(cfg, state, port, restart_rx).await;
    });
}

/// Long-running supervisor. Monitors the LSP Relay child via SSE; on
/// heartbeat timeout or connection failure, restarts the relay with
/// exponential backoff. Gives up after MAX_RESTART_ATTEMPTS recent
/// failures. A config restart (`MonitorExit::ConfigRestart`) is asked for
/// by the operator, so it bypasses both the backoff and the crash budget.
async fn run_supervisor(
    cfg: LspRelaySupervisorConfig,
    state: SharedNodeState,
    port: u16,
    mut restart_rx: mpsc::UnboundedReceiver<LspRelayRestartRequest>,
) {
    let mut history = RestartHistory::new();
    let mut in_startup_grace = true;

    // Wait for the initial LSP Relay to bind and start serving /events.
    {
        let deadline = Instant::now() + supervisor_defaults::STARTUP_GRACE;
        loop {
            if try_connect_events(&cfg.bind_host, port).await {
                tracing::info!("Initial LSP Relay is serving /events");
                break;
            }
            if state.read().await.lsp_relay_process.is_none() {
                tracing::warn!("Initial LSP Relay died during startup grace; entering restart loop");
                in_startup_grace = false;
                break;
            }
            if Instant::now() >= deadline {
                if lsp_relay_alive(&state, &cfg.bind_host, port).await {
                    tracing::warn!("Initial LSP Relay has not bound /events within {:?}, but process is still running; continuing startup wait", supervisor_defaults::STARTUP_GRACE);
                    sleep(supervisor_defaults::STARTUP_POLL).await;
                    continue;
                }
                tracing::warn!("Initial LSP Relay did not respond within {:?} and process is not alive; entering restart loop", supervisor_defaults::STARTUP_GRACE);
                in_startup_grace = false;
                break;
            }
            sleep(supervisor_defaults::STARTUP_POLL).await;
        }
    }

    loop {
        let exit_reason = match run_monitor_session(&cfg, &state, port, &mut in_startup_grace, &mut restart_rx).await {
            MonitorExit::Clean => {
                tracing::info!("LSP Relay monitor session ended cleanly");
                return;
            }
            MonitorExit::ConfigRestart => {
                let merged = drain_restart_requests(&mut restart_rx).await;
                tracing::info!(merged, "Restarting LSP Relay to pick up a registry change");
                restart_for_config(&cfg, &state, port).await;
                continue;
            }
            exit @ (MonitorExit::HeartbeatTimeout { .. } | MonitorExit::ConnectionLost) => exit,
        };

        if in_startup_grace {
            tracing::warn!("LSP Relay monitor session ended during startup grace — retrying shortly");
            sleep(supervisor_defaults::STARTUP_POLL).await;
            continue;
        }

        let relay_alive = try_connect_events(&cfg.bind_host, port).await;

        match exit_reason {
            MonitorExit::HeartbeatTimeout { elapsed_secs } => {
                let health = check_lsp_relay_health(&cfg.bind_host, port).await;
                if health.is_some() {
                    tracing::warn!(elapsed_secs, "LSP Relay heartbeat timeout, but /health probe succeeded — likely watchdog starvation, not relay stuck. Reconnecting without kill.");
                    continue;
                }
                tracing::warn!(elapsed_secs, "LSP Relay heartbeat timeout — /health probe also failed, killing stuck process");
                if relay_alive {
                    let pid = state.read().await.lsp_relay_process.as_ref().map(|e| e.pid);
                    if let Some(p) = pid
                        && p != 0
                    {
                        let _ = kill_lsp_relay(p).await;
                    }
                }
            }
            MonitorExit::ConnectionLost => {
                if relay_alive {
                    tracing::info!("LSP Relay /events connection lost but server is responding; reconnecting");
                    continue;
                }
            }
            // Handled above; the crash path below only sees the other two.
            MonitorExit::ConfigRestart | MonitorExit::Clean => unreachable!(),
        }

        if lsp_relay_alive(&state, &cfg.bind_host, port).await {
            tracing::info!("LSP Relay HTTP is not ready yet, but process is still alive; waiting instead of restarting");
            sleep(supervisor_defaults::STARTUP_POLL).await;
            continue;
        }

        {
            let mut s = state.write().await;
            s.lsp_relay_process = None;
        }
        // ADR-055 §6.7: the retained per-node lsps topic must reflect
        // the unavailable state (the Gateway version left this as
        // TODO(sidecar-mqtt)).
        publish_lsps_state(&cfg, false).await;

        let attempts = history.record(supervisor_defaults::RESTART_WINDOW);
        if attempts as u32 > supervisor_defaults::MAX_RESTART_ATTEMPTS {
            tracing::error!(attempts, "LSP Relay restart limit exceeded; giving up and clearing node LSP Relay state");
            {
                let mut s = state.write().await;
                s.lsp_relay_process = None;
            }
            publish_lsps_state(&cfg, false).await;
            return;
        }

        let backoff = backoff_with_jitter(
            attempts as u32,
            supervisor_defaults::RESTART_BACKOFF_MIN,
            supervisor_defaults::RESTART_BACKOFF_MAX,
        );
        tracing::info!(attempt = attempts, ?backoff, "Restarting LSP Relay process");
        sleep(backoff).await;

        match spawn_lsp_relay(&cfg.data_dir, port, &cfg.health_url, &cfg.bind_host, &cfg.dirs).await {
            Ok((new_state, child)) => {
                tracing::info!(pid = new_state.pid, port = new_state.port, attempt = attempts, "LSP Relay restarted");
                {
                    let mut s = state.write().await;
                    s.lsp_relay_process = Some(new_state.clone());
                }
                publish_lsps_state(&cfg, false).await;
                let new_child_pid = new_state.pid;
                let state_for_reaper = state.clone();
                tokio::spawn(async move {
                    let mut child = child;
                    let _ = child.wait().await;
                    tracing::warn!(pid = new_child_pid, "LSP Relay (respawned) exited");
                    let mut s = state_for_reaper.write().await;
                    let still_ours = s
                        .lsp_relay_process
                        .as_ref()
                        .map(|eps| eps.pid == new_child_pid)
                        .unwrap_or(false);
                    if still_ours {
                        s.lsp_relay_process = None;
                    }
                });
            }
            Err(e) => {
                if let Some(health) = check_lsp_relay_health(&cfg.bind_host, port).await {
                    let attached = super::lsp_relay::attach_existing_lsp_relay(port, Some(health));
                    let attached_ready = attached.ready;
                    tracing::info!(port, ready = attached_ready, "Reusing existing LSP Relay after restart failure");
                    {
                        let mut s = state.write().await;
                        s.lsp_relay_process = Some(attached);
                    }
                    publish_lsps_state(&cfg, attached_ready).await;
                } else {
                    tracing::error!(error = %e, "Failed to restart LSP Relay process");
                }
            }
        }

        // After a restart, give the new relay a short grace window to boot.
        {
            let deadline = Instant::now() + supervisor_defaults::STARTUP_GRACE;
            loop {
                if try_connect_events(&cfg.bind_host, port).await {
                    tracing::info!("Restarted LSP Relay is serving /events");
                    break;
                }
                if state.read().await.lsp_relay_process.is_none() {
                    tracing::warn!("Restarted LSP Relay died during grace window");
                    break;
                }
                if Instant::now() >= deadline {
                    if lsp_relay_alive(&state, &cfg.bind_host, port).await {
                        sleep(supervisor_defaults::STARTUP_POLL).await;
                        continue;
                    }
                    break;
                }
                sleep(supervisor_defaults::STARTUP_POLL).await;
            }
        }
    }
}

enum MonitorExit {
    Clean,
    HeartbeatTimeout { elapsed_secs: u64 },
    ConnectionLost,
    /// A write route asked the relay to reload the registry (§5.6).
    ConfigRestart,
}

/// Collapse a burst of restart requests into one (§5.6-1).
///
/// Returns how many requests the single restart will cover. The window is
/// extended by each arriving request but capped at
/// [`RESTART_DEBOUNCE_MAX`], so a UI that keeps writing cannot postpone the
/// restart forever.
async fn drain_restart_requests(rx: &mut mpsc::UnboundedReceiver<LspRelayRestartRequest>) -> usize {
    let mut merged = 0usize;
    while rx.try_recv().is_ok() {
        merged += 1;
    }
    let deadline = Instant::now() + RESTART_DEBOUNCE_MAX;
    while Instant::now() < deadline {
        match tokio::time::timeout(RESTART_DEBOUNCE, rx.recv()).await {
            Ok(Some(_)) => merged += 1,
            // Timeout, or the sender was dropped (no more requests possible).
            _ => break,
        }
    }
    merged
}

/// Restart the relay so it re-reads `{node_home}/lsp_servers.json` (§5.6
/// step 2).
///
/// Deliberately bypasses the crash backoff and the [`RestartHistory`]
/// budget: this restart was requested by the operator, not caused by a
/// failure, so counting it towards "give up after N crashes" would let a
/// user editing several servers permanently disable their LSP tooling.
async fn restart_for_config(cfg: &LspRelaySupervisorConfig, state: &SharedNodeState, port: u16) {
    let pid = state.read().await.lsp_relay_process.as_ref().map(|e| e.pid);
    if let Some(pid) = pid.filter(|pid| *pid != 0) {
        let _ = kill_lsp_relay(pid).await;
    }
    {
        let mut s = state.write().await;
        s.lsp_relay_process = None;
    }
    publish_lsps_state(cfg, false).await;

    match spawn_lsp_relay(&cfg.data_dir, port, &cfg.health_url, &cfg.bind_host, &cfg.dirs).await {
        Ok((new_state, child)) => {
            tracing::info!(
                pid = new_state.pid,
                port = new_state.port,
                "LSP Relay restarted after a registry change"
            );
            {
                let mut s = state.write().await;
                s.lsp_relay_process = Some(new_state.clone());
            }
            let child_pid = new_state.pid;
            let state_for_reaper = state.clone();
            tokio::spawn(async move {
                let mut child = child;
                let _ = child.wait().await;
                tracing::warn!(pid = child_pid, "LSP Relay (config restart) exited");
                let mut s = state_for_reaper.write().await;
                let still_ours = s
                    .lsp_relay_process
                    .as_ref()
                    .map(|eps| eps.pid == child_pid)
                    .unwrap_or(false);
                if still_ours {
                    s.lsp_relay_process = None;
                }
            });
        }
        Err(e) => {
            tracing::error!(error = %e, "Failed to restart LSP Relay after a registry change");
            return;
        }
    }

    // Same grace window as the crash path, so the next monitor session does
    // not treat a booting relay as a heartbeat timeout.
    let deadline = Instant::now() + supervisor_defaults::STARTUP_GRACE;
    loop {
        if try_connect_events(&cfg.bind_host, port).await {
            tracing::info!("Restarted LSP Relay is serving /events");
            break;
        }
        if state.read().await.lsp_relay_process.is_none() {
            tracing::warn!("LSP Relay died during the post-restart grace window");
            break;
        }
        if Instant::now() >= deadline {
            tracing::warn!(
                "LSP Relay did not serve /events within the post-restart grace window"
            );
            break;
        }
        sleep(supervisor_defaults::STARTUP_POLL).await;
    }
}

/// Run one SSE session: connect to /events, parse events, update shared
/// state. Returns when the connection ends or heartbeat times out.
async fn run_monitor_session(
    cfg: &LspRelaySupervisorConfig,
    state: &SharedNodeState,
    port: u16,
    in_startup_grace: &mut bool,
    restart_rx: &mut mpsc::UnboundedReceiver<LspRelayRestartRequest>,
) -> MonitorExit {
    let url = format!("http://{}:{port}/events", cfg.bind_host);
    tracing::info!(%url, "Connecting to LSP Relay SSE event stream");

    // SSE is a long-lived connection (hours/days). Use only a connect
    // timeout for the TCP handshake; the per-connection total-timeout
    // would kill the stream after 30s and falsely trigger a restart.
    // Liveness is enforced by the heartbeat watchdog at the app level.
    let client = sse_http_client();

    let resp = match client
        .get(&url)
        .header("Accept", "text/event-stream")
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "Failed to connect to LSP Relay /events");
            return MonitorExit::ConnectionLost;
        }
    };

    if !resp.status().is_success() {
        tracing::warn!(status = %resp.status(), "LSP Relay /events returned non-2xx");
        return MonitorExit::ConnectionLost;
    }

    *in_startup_grace = false;

    // Mark the LSP Relay as ready and publish the retained per-node lsps
    // topic. Without this, a freshly spawned relay would remain
    // permanently "not ready" because spawn_lsp_relay() initializes
    // ready=false and nothing ever promoted it (the exact gap the
    // Gateway's GET /api/lsp/endpoint hit — see the migration notes).
    {
        let mut s = state.write().await;
        if let Some(ref mut eps) = s.lsp_relay_process
            && !eps.ready
        {
            eps.ready = true;
            tracing::info!("LSP Relay marked as ready (port: {})", eps.port);
            drop(s);
            // ADR-055 §6.7: ready transition → publish AvailableLsps
            // with the advertise-host endpoint.
            publish_lsps_state(cfg, true).await;
            // ADR-091 §5.8 trigger (a): the relay is answering, so pull its
            // probe result into `install_state`. Not forced — a fresh relay
            // has an empty status cache and will probe for real either way,
            // while a relay that merely reconnected should serve from TTL.
            crate::middleware::domain::lsp_converge::spawn_converge(
                cfg.lsp_registry.clone(),
                cfg.bind_host.clone(),
                cfg.port,
                false,
                "relay-ready",
            );
        }
    }

    let mut stream = resp.bytes_stream();
    let mut buffer = String::new();

    let mut watchdog = HeartbeatWatchdog::new(
        Duration::from_secs(2),
        supervisor_defaults::HEARTBEAT_TIMEOUT,
    );

    loop {
        tokio::select! {
            // Refutable pattern: a dropped sender makes `recv()` return `None`
            // once, which disables this branch — the SSE session keeps running
            // rather than spinning on an exhausted channel.
            Some(_request) = restart_rx.recv() => {
                return MonitorExit::ConfigRestart;
            }
            status = watchdog.tick() => {
                match status {
                    HeartbeatStatus::Ok => {}
                    HeartbeatStatus::Timeout { elapsed_secs } => {
                        tracing::warn!(elapsed_secs, "LSP Relay heartbeat timeout");
                        return MonitorExit::HeartbeatTimeout { elapsed_secs };
                    }
                }
                let s = state.read().await;
                if s.lsp_relay_process.is_none() {
                    return MonitorExit::Clean;
                }
            }
            chunk = stream.next() => {
                match chunk {
                    Some(Ok(bytes)) => {
                        buffer.push_str(&String::from_utf8_lossy(&bytes));
                        while let Some(idx) = buffer.find("\n\n") {
                            let frame: String = buffer.drain(..idx + 2).collect();
                            match parse_sse_frame(&frame) {
                                Some(SseFrame::Heartbeat) => {
                                    watchdog.beat();
                                }
                                Some(SseFrame::State(_raw_json)) => {
                                    watchdog.beat();
                                    // LSP Relay state events are informational
                                    // (Starting, Ready, Error). Unlike embed,
                                    // there is no model state to track — the
                                    // relay is either serving or not.
                                }
                                Some(SseFrame::Comment(_)) | None => {}
                            }
                        }
                    }
                    Some(Err(e)) => {
                        tracing::warn!(error = %e, "SSE stream read error");
                        return MonitorExit::ConnectionLost;
                    }
                    None => {
                        tracing::info!("SSE stream closed by peer");
                        return MonitorExit::ConnectionLost;
                    }
                }
            }
        }
    }
}

/// Check if the LSP Relay process is alive (by PID or health check).
async fn lsp_relay_alive(state: &SharedNodeState, host: &str, port: u16) -> bool {
    let pid = state.read().await.lsp_relay_process.as_ref().map(|e| e.pid);
    match pid {
        Some(0) => check_lsp_relay_health(host, port).await.is_some(),
        Some(pid) => crate::middleware::common::process_ops::check_health(pid).await,
        None => false,
    }
}

/// Try once to connect to /events and confirm it returns 2xx.
async fn try_connect_events(host: &str, port: u16) -> bool {
    let url = format!("http://{host}:{port}/events");
    let client = http_client();
    match client
        .get(&url)
        .header("Accept", "text/event-stream")
        .timeout(Duration::from_secs(2))
        .send()
        .await
    {
        Ok(r) => r.status().is_success(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::NodeState;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    fn test_config() -> LspRelaySupervisorConfig {
        LspRelaySupervisorConfig {
            data_dir: std::path::PathBuf::from("/tmp/acowork-node"),
            port: 19878,
            health_url: "http://127.0.0.1:19900/health".to_string(),
            node_id: "local".to_string(),
            advertise_host: "127.0.0.1".to_string(),
            bind_host: "127.0.0.1".to_string(),
            dirs: super::super::lsp_relay::LspRelayDirs {
                config_dir: std::path::PathBuf::from("/tmp/acowork-node"),
                asset_dir: None,
            },
            lsp_registry: crate::middleware::domain::lsp_registry::for_tests(std::path::Path::new("/tmp/acowork-node"), None),
        }
    }

    #[test]
    fn test_supervisor_config_construction() {
        let cfg = test_config();
        assert_eq!(cfg.port, 19878);
        assert_eq!(cfg.health_url, "http://127.0.0.1:19900/health");
        assert_eq!(cfg.node_id, "local");
    }

    #[test]
    fn test_supervisor_config_minimal() {
        let cfg = LspRelaySupervisorConfig {
            data_dir: std::path::PathBuf::from("/tmp"),
            port: 0,
            health_url: "http://127.0.0.1:19900/health".to_string(),
            node_id: "gpu-1".to_string(),
            advertise_host: "192.168.1.10".to_string(),
            bind_host: "127.0.0.1".to_string(),
            dirs: super::super::lsp_relay::LspRelayDirs {
                config_dir: std::path::PathBuf::from("/tmp"),
                asset_dir: Some(std::path::PathBuf::from("/tmp/assets")),
            },
            lsp_registry: crate::middleware::domain::lsp_registry::for_tests(std::path::Path::new("/tmp"), None),
        };
        assert_eq!(cfg.port, 0);
        assert_eq!(cfg.advertise_host, "192.168.1.10");
        // D16: the runtime dir and the preset asset dir are separate knobs.
        assert_eq!(cfg.dirs.config_dir, std::path::PathBuf::from("/tmp"));
        assert_eq!(cfg.dirs.asset_dir, Some(std::path::PathBuf::from("/tmp/assets")));
    }

    /// §5.6-1: a burst of write routes must cost one restart, not N.
    #[tokio::test]
    async fn restart_requests_collapse_into_one() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        for _ in 0..3 {
            tx.send(LspRelayRestartRequest { reason: "form-submit" }).unwrap();
        }
        assert_eq!(drain_restart_requests(&mut rx).await, 3);
        // Drained, so the next restart request starts a fresh window.
        assert_eq!(drain_restart_requests(&mut rx).await, 0);
    }

    /// A request landing inside the window is merged rather than triggering a
    /// second restart (the add → set-args → install sequence).
    #[tokio::test]
    async fn a_request_inside_the_window_is_merged() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tx.send(LspRelayRestartRequest { reason: "added" }).unwrap();
        let late_tx = tx.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(200)).await;
            let _ = late_tx.send(LspRelayRestartRequest { reason: "updated" });
        });
        assert_eq!(drain_restart_requests(&mut rx).await, 2);
    }

    #[test]
    fn test_reconnect_max_is_reasonable() {
        // Should be at least 5 seconds and at most 60 seconds
        assert!(RECONNECT_MAX >= Duration::from_secs(5));
        assert!(RECONNECT_MAX <= Duration::from_secs(60));
    }

    #[tokio::test]
    async fn test_try_connect_events_unreachable() {
        let result = try_connect_events("127.0.0.1", 1).await;
        assert!(!result, "Port 1 should be unreachable");
    }

    #[tokio::test]
    async fn test_lsp_relay_alive_no_state() {
        let state: SharedNodeState = Arc::new(RwLock::new(NodeState::new(16)));
        let result = lsp_relay_alive(&state, "127.0.0.1", 1).await;
        assert!(!result, "Should be false when no relay process state");
    }
}
