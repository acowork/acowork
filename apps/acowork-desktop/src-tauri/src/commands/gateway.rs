//! Gateway configuration and process management commands.
//!
//! Frontend is the source of truth for gateway mode + URL (persisted in
//! its settingsStore). On startup the frontend MUST call
//! [`set_gateway_config`] to push its persisted values into Rust so that
//! all HTTP commands use the correct base URL and the local spawn is
//! skipped in remote mode. See module docs of `crate::state` for details.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::gateway_client::SystemStatusInfo;
use crate::state::{AppState, BootstrapStateView, GatewayMode};
use acowork_core::defaults;
use serde::{Deserialize, Serialize};
use tauri::Manager;

/// Payload for [`set_gateway_config`].
#[derive(Debug, Deserialize)]
pub struct GatewayConfigInput {
    /// `"local"`, `"remote"` or `"relay"` (anything else falls back to `local`)
    pub mode: String,
    /// User-configured Gateway URL. Used in ALL modes (single-topology:
    /// local mode defaults to `http://127.0.0.1:19876` but accepts any
    /// URL; the mode only controls whether Desktop spawns the Gateway.
    /// Relay mode points at the relay's device domain,
    /// e.g. `https://gw-abc.relay.example.com`).
    #[serde(default)]
    pub url: String,
}

/// Result of a local-gateway boot (probe-or-spawn).
///
/// `ownership` tells the frontend whether the reachable Gateway was
/// spawned by this Desktop App ("owned") or was already running and
/// merely adopted ("foreign"). Ownership drives the exit UX: Desktop
/// only offers to stop an *owned* Gateway on quit; a foreign Gateway
/// is never touched.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub enum GatewayOwnership {
    /// The Gateway was spawned by this Desktop process (and is tracked
    /// in `state.gateway_process`). Desktop may stop it on exit.
    Owned,
    /// A Gateway was already reachable at the configured URL and was
    /// adopted without spawning. Desktop must never stop it.
    Foreign,
}

impl GatewayOwnership {
    pub fn as_str(&self) -> &'static str {
        match self {
            GatewayOwnership::Owned => "owned",
            GatewayOwnership::Foreign => "foreign",
        }
    }
}

/// Returned by [`set_gateway_config`] so the frontend can re-sync after
/// reload / external mutation.
#[derive(Debug, Serialize)]
pub struct GatewayConfigOutput {
    pub mode: String,
    pub base_url: String,
}

/// Boot result returned by [`init_local_gateway`] / [`start_local_gateway`]:
/// the resolved base URL plus the ownership of the running Gateway.
#[derive(Debug, Clone, Serialize)]
pub struct GatewayBootResult {
    pub base_url: String,
    /// `"owned"` if Desktop spawned it, `"foreign"` if it was adopted.
    pub ownership: String,
}

/// Outcome of one local-Gateway boot pipeline.
pub type BootOutcome = Result<GatewayBootResult, DependencyNotReady>;

/// The in-flight boot's outcome broadcast, or `None` when idle.
///
/// Concurrent `init_local_gateway` callers share one pipeline through
/// this slot; see `AppState::gateway_boot_inflight`.
pub type SharedBootInflight =
    std::sync::Arc<tokio::sync::Mutex<Option<tokio::sync::watch::Receiver<Option<BootOutcome>>>>>;

/// Push the persisted gateway configuration from the frontend into Rust.
///
/// Mode-independent URL policy: **both** local and remote modes accept
/// the user-configured URL. This is the "single topology" principle —
/// local mode differs from remote only in that the Desktop App *spawns*
/// the Gateway when none is reachable; the Gateway itself, its config,
/// ports and bind addresses are identical in both modes. Local mode's
/// URL defaults to `http://127.0.0.1:19876` in the UI, but the user can
/// point it anywhere (including a LAN IP — in which case other machines
/// may connect to that Gateway exactly as if it were a "remote" one).
///
/// If the mode changes from local→remote/relay while a local Gateway is
/// running, the running local process is stopped to avoid leaving an
/// orphan on the shared port. The reverse (remote/relay→local) does NOT
/// auto-spawn; the frontend must call [`init_local_gateway`] to start a
/// new local instance. That spawn path clears any leftover ADR-087
/// detached Node before starting the owned Gateway (see [`spawn_gateway`]),
/// so relay→local does not leave two Nodes fighting over `:19900`.
///
/// Switching to a different Gateway URL does **not** silently kill a
/// foreign local Gateway/Node stack — that needs an explicit UI confirm
/// ([`stop_local_gateway_stack`]). Leaving local mode still stops a
/// Desktop-owned Gateway child (and its sidecars). The first sync after
/// launch only records the persisted URL — it is not a switch.
#[tauri::command]
pub async fn set_gateway_config(
    state: tauri::State<'_, AppState>,
    config: GatewayConfigInput,
) -> Result<GatewayConfigOutput, String> {
    let mode = GatewayMode::from_str(&config.mode);
    tracing::info!(
        "[CFG] set_gateway_config: mode={:?}, url={:?}",
        mode,
        config.url
    );

    // Resolve base_url — mode-independent. Empty URL falls back to the
    // shared default (covers legacy local-mode callers that omit it).
    let trimmed = config.url.trim().trim_end_matches('/').to_string();
    let base_url = if trimmed.is_empty() {
        defaults::GATEWAY_HTTP_URL.to_string()
    } else {
        trimmed
    };

    // Update HTTP client base_url
    {
        let mut client = state.gateway.write().await;
        client.set_base_url(base_url.clone());
    }

    // Update mode
    {
        let mut m = state.gateway_mode.write().await;
        *m = mode;
    }

    // If switching away from local (to remote OR relay), stop any
    // Desktop-owned Gateway *and* its sidecars (Node included). Leaving
    // local mode means this machine's stack must not keep respawning a
    // Node that would fight the remote Gateway's local Node. A foreign
    // (CLI-started) local Gateway is left alone here — claiming that
    // stack needs an explicit UI confirm via `stop_local_gateway_stack`.
    if mode != GatewayMode::Local {
        let mut proc = state.gateway_process.lock().await;
        if let Some(child) = proc.take() {
            tracing::info!(
                "[CFG] Switching to {}: stopping owned local Gateway stack (pid: {:?})",
                mode.as_str(),
                child.id()
            );
            let pid = child.id();
            crate::process_stop::stop_gateway_process(pid);
            let mut child = child; // Child::wait needs &mut
            let _ = child.wait();
        }
    }

    // Track Gateway identity across config pushes. A real Gateway *switch*
    // (different `gw_id`) used to silently kill only the local Node — that
    // left a supervising local Gateway free to respawn it. Stopping a
    // foreign local stack is now an explicit `stop_local_gateway_stack`
    // after the UI confirms. Same-Gateway address changes still re-point
    // the running Node (ADR-136).
    let previous_url = {
        let mut last = state.configured_gateway_url.lock().await;
        last.replace(base_url.clone())
    };
    if previous_url.as_deref() != Some(base_url.as_str()) {
        let previous_id = state.connected_gateway_id.lock().await.clone();
        let status = state.gateway.read().await.system_status().await.ok();
        let current_id = status
            .as_ref()
            .map(|s| s.gw_id.clone())
            .filter(|id| !id.is_empty());
        *state.connected_gateway_id.lock().await = current_id.clone();
        if !is_gateway_switch(
            previous_url.as_deref(),
            &base_url,
            previous_id.as_deref(),
            current_id.as_deref(),
        ) {
            if let Some(status) = status.as_ref() {
                // ADR-136: the SAME Gateway at another address (LAN → relay
                // after a Wi-Fi change, a new DHCP lease) — the node keeps
                // running and is re-pointed instead of restarted.
                switch_local_node_gateway(&base_url, status).await;
            }
        }
    }

    Ok(GatewayConfigOutput {
        mode: mode.as_str().to_string(),
        base_url,
    })
}

/// Whether a config push is a Gateway **switch** (different machine id).
///
/// Neither a repeated URL nor the first push after launch (`previous_url ==
/// None`, the persisted-config sync) is a switch. The id comparison (ADR-136)
/// only separates real address changes: the same Gateway machine reached over
/// loopback / LAN / relay is one Gateway. Used to decide whether to re-point
/// the running Node vs leave a foreign stack for the UI to claim.
fn is_gateway_switch(
    previous_url: Option<&str>,
    base_url: &str,
    previous_id: Option<&str>,
    current_id: Option<&str>,
) -> bool {
    // The first push has no previous side, so the id comparison would read
    // "unknown id" as a switch and kill a healthy node on every cold start.
    if previous_url.is_none() || previous_url == Some(base_url) {
        return false;
    }
    !matches!((previous_id, current_id), (Some(a), Some(b)) if a == b)
}

/// The `PATCH /node/gateway` body for a Gateway address (ADR-136).
///
/// `gateway` is the `HOST:PORT` the Node dials when it reaches the Gateway
/// directly; `gateway_tunnel` is the ADR-134 `/node-tunnel` URL when the
/// Gateway says this request arrived over the relay (`null` = direct). Same
/// derivation the spawn path uses, so a re-point and a fresh spawn agree.
///
/// `gateway_http_port` names the Gateway's HTTP listener for a direct
/// upstream — this address *is* the HTTP base, so its port is the fact the
/// Node would otherwise have to guess as `mqtt + 1`.
fn node_gateway_payload(
    gateway: &reqwest::Url,
    mqtt_port: u16,
    remote_origin: bool,
) -> serde_json::Value {
    let tunnel = if remote_origin {
        tunnel_url_for(gateway)
    } else {
        None
    };
    let http_port = if remote_origin {
        None
    } else {
        gateway.port_or_known_default()
    };
    serde_json::json!({
        "gateway": format!("{}:{mqtt_port}", gateway.host_str().unwrap_or_default()),
        "gateway_tunnel": tunnel,
        "gateway_http_port": http_port,
    })
}

/// ADR-136: hand the same Gateway's new address to the running local node.
///
/// A node dials the address it was spawned with (`--gateway`,
/// `--gateway-tunnel`), so a LAN → relay switch or a new DHCP lease leaves a
/// live process retrying a dead broker. Restarting it would take every
/// Runtime it hosts — and the turn it is in the middle of — with it, so the
/// node instead exposes `PATCH /node/gateway`: it swaps the upstream of its
/// stable local bridge and redials in place.
///
/// Nothing to do when this machine has no node for the bucket; a node that
/// refuses the call (an older binary without the route) only logs — it keeps
/// its old path until it is restarted, which is the pre-ADR-136 behaviour.
async fn switch_local_node_gateway(base_url: &str, status: &SystemStatusInfo) {
    let Ok(parsed) = reqwest::Url::parse(base_url) else {
        return;
    };
    let home = acowork_core::node::default_node_home();
    let Ok((id_key, addr_key)) = identity_keys(Some(&status.gw_id), status.mqtt_port, base_url)
    else {
        return;
    };
    let Ok(identity) = read_local_node_identity(&home, &id_key, &addr_key) else {
        return;
    };
    // Only a node that is actually up for THIS bucket can be re-pointed.
    if probe_local_node_proxy(&identity).await != LocalNodeProbe::Current {
        tracing::debug!("ADR-136: no running local node for {id_key}; nothing to re-point");
        return;
    }
    let url = format!(
        "http://127.0.0.1:{}/node/gateway",
        acowork_core::node::NODE_PROXY_PORT
    );
    let mut request = reqwest::Client::new()
        .patch(&url)
        .timeout(Duration::from_secs(5))
        .json(&node_gateway_payload(
            &parsed,
            status.mqtt_port,
            status.remote_origin,
        ));
    if let Some(token) = identity.node_token.as_deref() {
        request = request.header("X-ACowork-Node-Token", token);
    }
    match request.send().await {
        Ok(resp) if resp.status().is_success() => tracing::info!(
            "[CFG] Gateway address changed ({base_url}): re-pointed the running local node"
        ),
        Ok(resp) => tracing::warn!(
            "[CFG] local node refused the new Gateway path: HTTP {}",
            resp.status()
        ),
        Err(e) => tracing::warn!("[CFG] local node did not take the new Gateway path: {e}"),
    }
}

/// Read back the current configuration from Rust. Used by the frontend to
/// detect drift (e.g. after a Rust-side default change).
#[tauri::command]
pub async fn get_gateway_config(
    state: tauri::State<'_, AppState>,
) -> Result<GatewayConfigOutput, String> {
    let mode = *state.gateway_mode.read().await;
    let client = state.gateway.read().await;
    Ok(GatewayConfigOutput {
        mode: mode.as_str().to_string(),
        base_url: client.base_url().to_string(),
    })
}

/// Mirror the webview's account session into Rust (ADR-076 §决策 3).
///
/// The webview owns the token pair — it is the only party allowed to call
/// `/api/auth/refresh`, because refresh rotation has no grace window and
/// two concurrent rotations would revoke the whole family (ADR-076
/// §10.1 #3). Rust therefore only mirrors the current access token, so that
/// every command-issued Gateway request carries `Authorization: Bearer`,
/// and asks the webview for a newer one when the Gateway answers 401
/// (`gateway-auth-required` event → webview rotates → this command again).
///
/// `None` clears the mirror (logout, or a refresh that ended the session)
/// and releases any request still waiting on a renewal.
#[tauri::command]
pub async fn set_gateway_access_token(
    state: tauri::State<'_, AppState>,
    access_token: Option<String>,
) -> Result<(), String> {
    state.gateway_auth.set_access_token(access_token);
    Ok(())
}

/// Ensure a Gateway is running at the configured URL (local mode) and
/// wait for bootstrap READY.
///
/// This is the ONLY place local Gateway is spawned. It is called from the
/// frontend (SplashScreen init) after `set_gateway_config`, so we know:
///   - The mode is `local` (otherwise this is an error)
///   - `GatewayClient.base_url` is the address the user wants (default
///     `http://127.0.0.1:19876`, but any URL is accepted — single
///     topology, the mode only decides whether we spawn).
///
/// **Probe-then-spawn**: if a Gateway is already reachable at the
/// configured URL (started manually, left over from a previous run, or
/// on a remote host), it is adopted without spawning and reported as
/// `ownership = "foreign"`. Only when nothing answers do we spawn a
/// child (`ownership = "owned"`). This is what makes local mode work
/// against an already-running Gateway — Desktop never fights over the
/// port.
///
/// ADR-059: returns once the Gateway's bootstrap snapshot reaches
/// `phase=READY` (max ~30s) — one wait covers liveness AND subsystem
/// readiness (vault / mqtt / node.local / system_agent / publisher).
/// On timeout a structured `dependency_not_ready` is returned; the old
/// `/health` poll is gone (liveness-only endpoint, §1.3).
#[tauri::command]
pub async fn init_local_gateway(
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<GatewayBootResult, DependencyNotReady> {
    {
        let m = state.gateway_mode.read().await;
        if *m != GatewayMode::Local {
            return Err(DependencyNotReady::install_failed(format!(
                "init_local_gateway called in {:?} mode; refusing to spawn local process",
                *m
            )));
        }
    }

    // Coalesce concurrent boots onto one pipeline. See
    // `AppState::gateway_boot_inflight` for why concurrent callers exist.
    let outcome_tx = loop {
        let mut slot = state.gateway_boot_inflight.lock().await;
        match slot.as_ref() {
            None => {
                let (tx, rx) = tokio::sync::watch::channel(None);
                *slot = Some(rx);
                break tx;
            }
            Some(rx) => {
                let mut rx = rx.clone();
                drop(slot);
                tracing::info!("[BOOT] joining an in-flight Gateway boot");
                loop {
                    if let Some(outcome) = rx.borrow_and_update().clone() {
                        return outcome;
                    }
                    if rx.changed().await.is_err() {
                        // Owner vanished without publishing an outcome
                        // (its command future was dropped). Take over
                        // rather than hanging or reporting a false error.
                        break;
                    }
                }
            }
        }
    };

    let result = run_local_gateway_boot(&state, &app_handle).await;
    // Publish before clearing: a joiner reads the value, not the slot.
    let _ = outcome_tx.send(Some(result.clone()));
    *state.gateway_boot_inflight.lock().await = None;
    result
}

/// The actual boot pipeline, run by exactly one caller at a time.
async fn run_local_gateway_boot(
    state: &AppState,
    app_handle: &tauri::AppHandle,
) -> Result<GatewayBootResult, DependencyNotReady> {
    // Probe-then-spawn: the spawn path itself re-checks reachability under
    // a lock (concurrency-safe); here we just need the outcome.
    let ownership = spawn_gateway(state, app_handle)
        .await
        .map_err(DependencyNotReady::install_failed)?;
    let base_url = adopt_spawned_base_url(state, &ownership).await;

    // Wait for READY on the configured URL. When ownership is "foreign",
    // the gateway is already up; this wait doubles as the health probe.
    let client = bootstrap_probe_client()?;
    wait_for_bootstrap_ready(&client, &base_url, BOOTSTRAP_TIMEOUT_SECS).await?;

    Ok(GatewayBootResult {
        base_url,
        ownership: ownership.as_str().to_string(),
    })
}

/// The address a Desktop-spawned Gateway actually serves reliably.
///
/// `spawn_gateway` starts the child on `0.0.0.0:{GATEWAY_HTTP_PORT}` (the
/// 2026-11-13 product decision — see the spawn code), so the canonical
/// `http://127.0.0.1:{GATEWAY_HTTP_PORT}` is always one of its valid
/// addresses. A configured *loopback alias* — `http://localhost:19876`,
/// `http://[::1]:19876`, or a different port — cannot be served by that
/// child, so probing and every later request would hit a black hole while
/// the process runs happily on the real port. That is exactly the
/// "mode=local but address=remote" deadlock in another guise: the URL
/// decides whether we spawn, so once we DID spawn, Rust must own the truth
/// about where the child answers. The canonical URL is preferred over the
/// machine's LAN IP: loopback is immune to every future network change.
///
/// Returns the URL the caller should use (and report back to the frontend)
/// after re-pointing the client when needed.
async fn adopt_spawned_base_url(state: &AppState, ownership: &GatewayOwnership) -> String {
    let mut base_url = state.gateway.read().await.base_url().to_string();
    if *ownership != GatewayOwnership::Owned {
        return base_url;
    }
    let canonical = defaults::GATEWAY_HTTP_URL.to_string();
    if base_url != canonical {
        tracing::warn!(
            "[BOOT] spawned Gateway listens on {canonical}; re-pointing base_url from {base_url}"
        );
        state.gateway.write().await.set_base_url(canonical.clone());
        // Keep the last-configured address in step with the re-pointed client:
        // the frontend adopts the canonical URL, and its next config push
        // must not read that as a Gateway switch.
        *state.configured_gateway_url.lock().await = Some(canonical.clone());
        base_url = canonical;
    }
    base_url
}

/// Time budget for waiting on the Gateway bootstrap phase (seconds).
/// Shared by every command that gates on bootstrap READY.
const BOOTSTRAP_TIMEOUT_SECS: u64 = 30;

/// ADR-113: how long `create_local_node` lets `GET /api/nodes` converge on
/// an already-running node (one whose `identity.json` we can read) before
/// deciding to spawn. Bounded so a genuinely missing node still starts
/// promptly; 0 when this machine has no identity yet (nothing to dedup).
const LOCAL_NODE_DEDUP_WINDOW: Duration = Duration::from_millis(1500);

/// HTTP client used to poll `/api/bootstrap` (short per-request timeout;
/// the poll loop in [`wait_for_bootstrap_ready`] retries every 500 ms).
fn bootstrap_probe_client() -> Result<reqwest::Client, DependencyNotReady> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| {
            DependencyNotReady::install_failed(format!("Failed to build HTTP client: {}", e))
        })
}

/// Structured error: a prerequisite of a bootstrap-dependent command was
/// not satisfied.
///
/// Serialised as-is into the Tauri `Err` payload, so the frontend can
/// branch on `error_code` instead of string-matching (ADR-059 §7).
#[derive(Debug, Clone, Serialize)]
pub struct DependencyNotReady {
    /// `"dependency_not_ready"` (bootstrap never reached READY) or
    /// `"install_failed"` (internal install error, kept for parity).
    pub error_code: String,
    /// What was not ready, e.g. `"gateway.bootstrap"`. Empty for
    /// `install_failed` (general command failure — no specific subsystem
    /// was the blocker; the caller decides how to phrase it).
    pub dependency: String,
    /// Bootstrap phase observed at failure time (empty for install errors).
    pub phase: String,
    /// Human-readable detail for the log / diagnostics.
    pub detail: String,
    /// Timeout budget that elapsed (seconds).
    pub timeout_secs: u64,
}

impl DependencyNotReady {
    fn not_ready(dependency: &str, phase: &str, detail: String, timeout_secs: u64) -> Self {
        Self {
            error_code: "dependency_not_ready".to_string(),
            dependency: dependency.to_string(),
            phase: phase.to_string(),
            detail,
            timeout_secs,
        }
    }

    fn install_failed(detail: String) -> Self {
        Self {
            error_code: "install_failed".to_string(),
            dependency: String::new(),
            phase: String::new(),
            detail,
            timeout_secs: 0,
        }
    }
}

/// Return the latest Gateway bootstrap snapshot.
///
/// Priority:
/// 1. `AppState.bootstrap_state` — kept fresh by the MQTT bootstrap
///    handler (`acowork/global/bootstrap` retained topic, ADR-059);
/// 2. one-shot `GET /api/bootstrap` when the cache is empty (MQTT not
///    connected yet) — result is cached for subsequent calls.
#[tauri::command]
pub async fn get_bootstrap(
    state: tauri::State<'_, AppState>,
) -> Result<BootstrapStateView, String> {
    // Cache hit: MQTT retained re-delivery already gave us the snapshot.
    if let Some(view) = state.bootstrap_state.read().await.clone() {
        tracing::debug!(
            "[BOOTSTRAP] get_bootstrap cache hit phase={} version={}",
            view.phase,
            view.version
        );
        return Ok(view);
    }

    // Cache miss: pull once over HTTP and cache the result.
    let base_url = state.gateway.read().await.base_url().to_string();
    tracing::debug!(
        "[BOOTSTRAP] get_bootstrap cache miss — HTTP fallback to {}",
        base_url
    );
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {}", e))?;
    let resp = client
        .get(format!("{}/api/bootstrap", base_url))
        .send()
        .await
        .map_err(|e| format!("GET /api/bootstrap failed: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!(
            "GET /api/bootstrap returned HTTP {}",
            resp.status()
        ));
    }
    let view: BootstrapStateView = resp
        .json()
        .await
        .map_err(|e| format!("GET /api/bootstrap parse error: {}", e))?;
    tracing::debug!(
        "[BOOTSTRAP] get_bootstrap HTTP fallback OK phase={} version={}",
        view.phase,
        view.version
    );
    *state.bootstrap_state.write().await = Some(view.clone());
    Ok(view)
}

/// Wait for the Gateway's bootstrap phase to reach `READY`.
///
/// Polls `GET /api/bootstrap` — the readiness source of truth
/// (ADR-059 §5.1) — every 500 ms until:
/// - `READY` → `Ok(snapshot)` — every required subsystem is up;
/// - `DEGRADED` → `Ok(snapshot)` with a warning — optional subsystems
///   failed but the Gateway still serves its feature surface;
/// - `FAILED` / `SHUTTING_DOWN` → immediate `Err` — do not burn the
///   remaining timeout on a dead Gateway;
/// - the timeout elapses → `Err(DependencyNotReady)`.
///
/// Replaces the old "poll /health + fixed sleep" + `wait_for_node_online`
/// steps: subsystem readiness (vault / mqtt / node.local / system_agent /
/// publisher) is aggregated into the phase, so one wait covers what the
/// two heuristics approximated.
async fn wait_for_bootstrap_ready(
    client: &reqwest::Client,
    gateway_url: &str,
    timeout_secs: u64,
) -> Result<BootstrapStateView, DependencyNotReady> {
    use tokio::time::{Duration, sleep};
    let deadline = std::time::Instant::now() + Duration::from_secs(timeout_secs);
    let mut last: Option<BootstrapStateView> = None;
    while std::time::Instant::now() < deadline {
        match client
            .get(format!("{}/api/bootstrap", gateway_url))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                match resp.json::<BootstrapStateView>().await {
                    Ok(view) => match view.phase.as_str() {
                        "READY" => {
                            tracing::info!("[BOOTSTRAP] Gateway READY (v{})", view.version);
                            return Ok(view);
                        }
                        "DEGRADED" => {
                            tracing::warn!(
                                "[BOOTSTRAP] Gateway DEGRADED ({}), proceeding",
                                view.phase_detail
                            );
                            return Ok(view);
                        }
                        "FAILED" | "SHUTTING_DOWN" => {
                            return Err(DependencyNotReady::not_ready(
                                "gateway.bootstrap",
                                &view.phase,
                                format!("Gateway {}: {}", view.phase, view.phase_detail),
                                timeout_secs,
                            ));
                        }
                        _ => {
                            last = Some(view);
                        }
                    },
                    Err(e) => {
                        tracing::debug!("[BOOTSTRAP] /api/bootstrap parse error: {}", e);
                    }
                }
            }
            Ok(resp) => {
                // 404: pre-ADR-059 Gateway without /api/bootstrap — keep
                // polling until the timeout so the error message below is
                // accurate about what happened.
                tracing::debug!("[BOOTSTRAP] /api/bootstrap returned HTTP {}", resp.status());
            }
            Err(e) => {
                tracing::debug!("[BOOTSTRAP] /api/bootstrap request error: {}", e);
            }
        }
        sleep(Duration::from_millis(500)).await;
    }
    Err(DependencyNotReady::not_ready(
        "gateway.bootstrap",
        last.as_ref().map(|v| v.phase.as_str()).unwrap_or("unknown"),
        format!("Gateway did not reach phase READY within {}s", timeout_secs),
        timeout_secs,
    ))
}

/// Start the local Gateway process (used by the Settings page "Start" button).
///
/// Refuses in remote mode. Use [`init_local_gateway`] on first launch
/// instead — this entry point is only for manual restart.
///
/// ADR-059: waits for bootstrap `phase=READY` (same wait as
/// [`init_local_gateway`]); never polls `/health` for readiness.
#[tauri::command]
pub async fn start_local_gateway(
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<GatewayBootResult, DependencyNotReady> {
    {
        let m = state.gateway_mode.read().await;
        if *m != GatewayMode::Local {
            return Err(DependencyNotReady::install_failed(format!(
                "start_local_gateway called in {:?} mode; refusing to spawn",
                *m
            )));
        }
    }
    let ownership = spawn_gateway(&state, &app_handle)
        .await
        .map_err(DependencyNotReady::install_failed)?;
    let base_url = adopt_spawned_base_url(&state, &ownership).await;
    let client = bootstrap_probe_client()?;
    wait_for_bootstrap_ready(&client, &base_url, BOOTSTRAP_TIMEOUT_SECS).await?;
    Ok(GatewayBootResult {
        base_url,
        ownership: ownership.as_str().to_string(),
    })
}

/// Ensure a Gateway child is running; report who owns it.
/// Used by both `start_local_gateway` command and `init_local_gateway`.
///
/// Before an **owned** spawn, any leftover ADR-087 detached Node
/// (`create_local_node` from a prior relay/remote session) is terminated,
/// Windows sidecars are reaped, and `:19900` must drain — otherwise the
/// spawn fails closed. Foreign adopt returns earlier and leaves that Node
/// alone.
///
/// # Concurrency
///
/// This function is safe to call concurrently from multiple Tauri commands.
/// The entire decision pipeline (`check in-process handle → probe URL →
/// kill stale → clear detached Node → spawn → store`) runs under a single
/// `Mutex` critical section, so React StrictMode's dev double-invocation,
/// or any other race, results in **at most one** child Gateway process.
/// Late callers see the freshly-spawned child stored in
/// `state.gateway_process` and return immediately. A URL probe additionally
/// detects Gateway instances already running (started manually, or a
/// leftover from a crashed previous run still holding the port) and adopts
/// them without spawning — reported as [`GatewayOwnership::Foreign`].
pub async fn spawn_gateway(
    state: &AppState,
    app_handle: &tauri::AppHandle,
) -> Result<GatewayOwnership, String> {
    tracing::info!("[BOOT] spawn_gateway entered");

    // ── Single critical section: serialise check → spawn → store ─────
    // Holding the lock across the spawn guarantees that any concurrent
    // caller observes either `None` (and waits) or a valid `Child`
    // (and skips the work entirely).
    let mut proc_guard = state.gateway_process.lock().await;

    // 1) In-process handle check: did we already spawn one?
    if let Some(ref mut child) = *proc_guard
        && child_process_is_alive(child)
    {
        tracing::info!("[BOOT] Gateway already running (in-process handle), skipping spawn");
        return Ok(GatewayOwnership::Owned);
    }
    // The handle is stale (the child exited since we spawned it): clear it
    // and fall through to probe/spawn. The previous "alive" check compared
    // `child.id() > 0`, which is ALWAYS true — a reaped or dead child kept
    // its spawn-time PID — so a crashed/hung Gateway could never be
    // respawned: every retry hit "already running, skipping spawn" and the
    // boot loop timed out forever (2026-11-14).
    *proc_guard = None;

    // 2) URL probe: is there already a Gateway listening on the
    //    configured URL? Covers a manually-started Gateway, a remote
    //    Gateway the user pointed local mode at, and a stale process
    //    from a previous run that is reachable but was never tracked in
    //    our handle. In every case we adopt rather than fight over the
    //    port (single-topology: the configured URL is authoritative).
    let base_url = state.gateway.read().await.base_url().to_string();
    if is_gateway_reachable(&base_url).await {
        tracing::info!(
            "[BOOT] Gateway already reachable at {} — adopting (foreign), skipping spawn",
            base_url
        );
        return Ok(GatewayOwnership::Foreign);
    }

    // 2b) A Gateway mid-STARTUP holds the port before /health answers (a
    //     debug build needs seconds to bring up user/pm/doc/memory). One
    //     failed probe must NOT condemn it: 2026-11-13 incident — the
    //     Desktop killed a script-started remote-mode Gateway inside its
    //     startup window and replaced it with a loopback-only child, and
    //     every phone pairing against the LAN address went dark. Retry
    //     briefly; only a port holder that never wakes up is stale.
    #[cfg(target_os = "windows")]
    {
        if !pids_listening_on(defaults::GATEWAY_HTTP_PORT).is_empty() {
            use tokio::time::{Duration, sleep};
            const STARTUP_GRACE_ATTEMPTS: u32 = 16; // ~8 s at 500 ms
            for attempt in 1..=STARTUP_GRACE_ATTEMPTS {
                tracing::info!(
                    "[BOOT] port {} is held but /health did not answer — waiting for a starting Gateway (attempt {}/{})",
                    defaults::GATEWAY_HTTP_PORT,
                    attempt,
                    STARTUP_GRACE_ATTEMPTS
                );
                sleep(Duration::from_millis(500)).await;
                if is_gateway_reachable(&base_url).await {
                    tracing::info!(
                        "[BOOT] Gateway became reachable at {} — adopting (foreign), skipping spawn",
                        base_url
                    );
                    return Ok(GatewayOwnership::Foreign);
                }
            }
            tracing::warn!(
                "[BOOT] port {} is held but its owner never answered /health within the grace window — treating it as stale",
                defaults::GATEWAY_HTTP_PORT
            );
        }
    }

    // 3) Kill any stale local Gateway from a previous run.
    //    We only get here if no in-process handle AND the URL is
    //    unreachable, so nothing is legitimately holding the port.
    tracing::info!("[BOOT] Checking for stale Gateway processes...");
    kill_stale_gateway_process();
    tracing::info!("[BOOT] Stale Gateway cleanup done");

    // 3b) Clear a leftover ADR-087 detached Node (relay/remote mode's
    //     `create_local_node`) before the new Gateway supervises its own.
    //     Leaving local stops the owned stack; the reverse path did not —
    //     switching relay→local then spawned a second Node on :19900.
    //     Foreign-adopt returns above, so a Node belonging to an adopted
    //     Gateway is never touched here. Fail closed: a kill/probe error or
    //     a port that will not drain aborts the owned spawn.
    let killed = terminate_local_node_pids().map_err(|e| {
        format!("cannot clear leftover local Node before owned Gateway spawn: {e}")
    })?;
    if !killed.is_empty() {
        tracing::info!(
            pids = ?killed,
            "[BOOT] Cleared detached local Node(s) before owned Gateway spawn"
        );
    }
    // Windows: the Node may have left re-parented runtime / lsp-relay
    // outside the `/T` tree (same survivors `stop_gateway_process` reaps).
    // Safe here — foreign-adopt returned above and we are about to own
    // the full local stack.
    #[cfg(target_os = "windows")]
    crate::process_stop::reap_sidecars();
    wait_node_proxy_port_gone(Duration::from_secs(5)).await?;

    // 4) Find binary + spawn the new child.
    let gateway_bin = find_gateway_binary(app_handle.clone())?;
    tracing::info!("[BOOT] Starting local Gateway: {}", gateway_bin.display());

    // Get Tauri resource directory — where bundled assets (lsp_servers.json,
    // lsp_install/, offline_providers.json, etc.) are extracted.
    // Pass it to Gateway via ACOWORK_LSP_CONFIG_DIR env var. The Gateway
    // passes this to the LSP Relay subprocess, which uses it to locate
    // lsp_servers.json and install scripts.
    let resource_dir = app_handle
        .path()
        .resource_dir()
        .map_err(|e| format!("Failed to get resource dir: {}", e))?;
    tracing::info!("[BOOT] Tauri resource_dir: {}", resource_dir.display());

    // Advertise host: the default-route interface's IPv4 — the address
    // LAN peers (phone QR pairing, remote nodes) can actually reach.
    // Falls back to loopback when no route exists (fully offline
    // machine: the 0.0.0.0 bind below still serves loopback clients).
    // Virtual adapters (WSL vEthernet, security-suite NICs) sort first
    // in interface enumeration, so the interface LIST must never be
    // used for this — see `netinfo::default_route_ipv4`.
    let advertise_host =
        crate::commands::netinfo::default_route_ipv4().unwrap_or_else(|| "127.0.0.1".to_string());
    tracing::info!("[BOOT] Local Gateway advertise host: {advertise_host}");

    let mut command = Command::new(&gateway_bin);
    command
        .current_dir(&resource_dir)
        // A daemon child must have NO interactive capability. In dev the
        // Desktop itself runs inside a terminal (`npm run tauri dev`), so
        // inheriting fd 0/1/2 gives the Gateway a real TTY and
        // `cli::can_prompt_interactively()` then claims "a human is
        // attached" — on a fresh install that sent the Gateway into
        // rpassword's blocking first-boot prompt and it never bound a port
        // (2026-11-14). Gateway diagnostics go to its own rolling log
        // file; stdout/stderr stay inherited for the dev console.
        .stdin(std::process::Stdio::null())
        .env("ACOWORK_GATEWAY_DAEMON", "true")
        // info by default: debug + a flapping remote node still floods the
        // rolling log (capability re-register / inventory / rumqttd). Operators
        // can raise the level from Settings when diagnosing.
        .env("ACOWORK_GATEWAY_LOG_LEVEL", "info")
        .env(
            "RUST_LOG",
            "info,rumqttd=off,rumqttc=off,h2=warn,hyper=warn,hyper_util=warn,tower=warn,tower_http=warn",
        )
        .env(
            "ACOWORK_LSP_CONFIG_DIR",
            resource_dir.to_string_lossy().to_string(),
        )
        // 2026-11-13 product decision: bind 0.0.0.0 (both listeners), not
        // loopback. A loopback-only child made the phone's pairing QR —
        // which carries the LAN IP — permanently unreachable: Desktop
        // worked on localhost while every other device was locked out,
        // the exact "one client works, everyone else dead" shape ADR-115
        // exists to prevent. Safe now because the account system is
        // ALWAYS on (ADR-114: every route requires a bearer token except
        // a tiny public set, and first-boot setup is loopback-peer-only
        // regardless of bind).
        .env("ACOWORK_GATEWAY_ADVERTISE_HOST", &advertise_host)
        .arg("--addr")
        .arg(format!("0.0.0.0:{}", defaults::GATEWAY_HTTP_PORT))
        .arg("--mqtt-addr")
        .arg(format!("0.0.0.0:{}", defaults::GATEWAY_MQTT_PORT));
    // Suppress the pop-up Windows Terminal / conhost window. The Gateway
    // is a console-subsystem binary, so when spawned from a non-console
    // parent (the Tauri WebView2 host), Windows otherwise allocates a new
    // console and the user's screen gets a flashing terminal showing the
    // gateway's startup banner — confusing in a desktop app. Logs are
    // already captured by the Gateway's own file logger
    // (data/logs/gateway.log), and debug output is forwarded to the
    // Tauri dev console in dev mode. CREATE_NO_WINDOW has no effect on
    // macOS / Linux; the cfg gate keeps it platform-correct.
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    if let Some(ort_lib_dir) = locate_bundled_ort_lib_dir(&gateway_bin, &resource_dir) {
        inject_ort_env(&mut command, &ort_lib_dir);
        tracing::info!(ort_lib_dir = %ort_lib_dir.display(), "Injected bundled ORT for Gateway");
    }
    let child = command
        .spawn()
        .map_err(|e| format!("Failed to spawn Gateway process: {}", e))?;

    let pid = child.id();
    tracing::info!("[BOOT] Gateway process spawned, pid: {:?}", pid);

    // 5) Store the handle. The next concurrent caller will see this
    //    inside the same lock and return early at step 1.
    //
    // NOTE: no Windows Job Object / KILL_ON_JOB_CLOSE here. Gateway
    // lifecycle is a *policy decision* made at exit time (see
    // `state.gateway_exit_policy` and the tray quit dialog): the user may
    // choose to keep the Gateway running after Desktop quits. Job-object
    // auto-kill would make that impossible, and explicit `taskkill /T /F`
    // in `stop_local_gateway` already provides the same process-tree kill
    // when stopping IS requested. A crashed Desktop may leave an orphaned
    // Gateway behind; it is then adopted (not duplicated) by the next run's
    // probe-then-spawn, so this is safe.
    *proc_guard = Some(child);

    Ok(GatewayOwnership::Owned)
}

/// Stop the locally running Gateway process and all its children.
///
/// On Windows, uses `taskkill /T /F` to kill the process tree, then reaps the
/// sidecars that detach from that tree (LSP relay, Node, the Runtimes the Node
/// hosts, embed, PM, doc, user) by image name — see [`crate::process_stop`].
/// On Unix, sends SIGINT so the Gateway's signal handler cleans up
/// children before exiting.
#[tauri::command]
pub async fn stop_local_gateway(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let mut proc = state.gateway_process.lock().await;
    if let Some(child) = proc.take() {
        let pid = child.id();
        tracing::info!(pid = pid, "Stopping local Gateway process tree");

        crate::process_stop::stop_gateway_process(pid);

        // Reap the child to avoid zombies
        let mut child = child; // Child::wait needs &mut
        let _ = child.wait();
    }
    *proc = None;
    Ok(())
}

/// Check if the local Gateway process is currently running.
#[tauri::command]
pub async fn get_local_gateway_status(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    let mut proc = state.gateway_process.lock().await;
    if let Some(ref mut child) = *proc {
        Ok(child_process_is_alive(child))
    } else {
        Ok(false)
    }
}

// ── Helper functions ────────────────────────────────────────────────────

fn locate_bundled_ort_lib_dir(gateway_bin: &Path, resource_dir: &Path) -> Option<PathBuf> {
    let gateway_dir = gateway_bin.parent();
    let candidates = [gateway_dir, Some(resource_dir)];
    for dir in candidates.into_iter().flatten() {
        if ort_lib_exists(dir) {
            return Some(dir.to_path_buf());
        }
    }
    locate_workspace_ort_lib_dir()
}

fn locate_workspace_ort_lib_dir() -> Option<PathBuf> {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let mut base = PathBuf::from(manifest_dir);
    for _ in 0..3 {
        base = base.parent()?.to_path_buf();
    }
    let ort_base = base.join(".ort");
    let entries = std::fs::read_dir(ort_base).ok()?;
    for entry in entries.flatten() {
        let lib_dir = entry.path().join("lib");
        if ort_lib_exists(&lib_dir) {
            return Some(lib_dir);
        }
    }
    None
}

fn ort_lib_exists(dir: &Path) -> bool {
    let lib_path = if cfg!(windows) {
        dir.join("onnxruntime.dll")
    } else if cfg!(target_os = "macos") {
        dir.join("libonnxruntime.dylib")
    } else {
        dir.join("libonnxruntime.so")
    };
    lib_path.exists()
}

fn inject_ort_env(command: &mut Command, ort_lib_dir: &Path) {
    let dylib_path = if cfg!(windows) {
        ort_lib_dir.join("onnxruntime.dll")
    } else if cfg!(target_os = "macos") {
        ort_lib_dir.join("libonnxruntime.dylib")
    } else {
        ort_lib_dir.join("libonnxruntime.so")
    };
    command.env("ORT_LIB_LOCATION", ort_lib_dir);
    command.env("ORT_DYLIB_PATH", dylib_path);
    command.env("ORT_PREFER_DYNAMIC_LINK", "1");

    #[cfg(windows)]
    {
        let previous = std::env::var("PATH").unwrap_or_default();
        command.env("PATH", format!("{};{}", ort_lib_dir.display(), previous));
    }
    #[cfg(target_os = "macos")]
    {
        let previous = std::env::var("DYLD_LIBRARY_PATH").unwrap_or_default();
        command.env(
            "DYLD_LIBRARY_PATH",
            format!("{}:{}", ort_lib_dir.display(), previous),
        );
    }
    #[cfg(target_os = "linux")]
    {
        let previous = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        command.env(
            "LD_LIBRARY_PATH",
            format!("{}:{}", ort_lib_dir.display(), previous),
        );
    }
}

/// Find the Gateway binary next to the current executable.
pub fn find_gateway_binary(app_handle: tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    find_bundled_binary(&app_handle, "acowork-gateway")
}

/// Locate a bundled sibling binary (`acowork-gateway`, `acowork-node`, …)
/// next to the Desktop executable or in the resource directory; in dev
/// builds falls back to the workspace `target/{profile}` dirs.
/// (ADR-087: extracted from `find_gateway_binary` for `create_local_node`.)
pub fn find_bundled_binary(
    app_handle: &tauri::AppHandle,
    stem: &str,
) -> Result<std::path::PathBuf, String> {
    // In development, binaries live next to current_exe in target/release/
    // or target/debug/. In production (bundled), they're extracted next
    // to the Desktop app.
    let exe_dir = std::env::current_exe()
        .map_err(|e| format!("Failed to get current exe path: {}", e))?
        .parent()
        .ok_or("Current exe has no parent directory")?
        .to_path_buf();

    // Also check the Tauri resource directory (for bundled builds)
    let resource_dir = app_handle.path().resource_dir().unwrap_or(exe_dir.clone());

    let names = [format!("{stem}.exe"), stem.to_string()];
    for dir in [&exe_dir, &resource_dir] {
        for name in &names {
            let path = dir.join(name);
            if path.exists() {
                return Ok(path);
            }
        }
    }

    // Also try the workspace target/ directory for dev convenience.
    // Check release first, then debug.
    if let Ok(manifest_dir) =
        std::env::var("CARGO_MANIFEST_DIR").or_else(|_| std::env::var("TAURI_DEV_DIR"))
    {
        let manifest_path = std::path::PathBuf::from(&manifest_dir);
        // manifest_dir = .../apps/acowork-desktop/src-tauri
        // Go up 3 levels to workspace root: .../apps/acowork-desktop/src-tauri -> .../
        let mut base = manifest_path.clone();
        for _ in 0..3 {
            if let Some(parent) = base.parent() {
                base = parent.to_path_buf();
            } else {
                break;
            }
        }

        for profile in &["release", "debug"] {
            let target_dir = base.join("target").join(profile);
            for name in &names {
                let path = target_dir.join(name);
                if path.exists() {
                    return Ok(path);
                }
            }
        }
    }

    Err(format!(
        "Binary `{stem}` not found. Searched: {:?}",
        [&exe_dir, &resource_dir]
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
    ))
}

/// This machine's node identity for one Gateway bucket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LocalNodeIdentity {
    /// Stable routing key of the bucket, `None` when this Gateway has no
    /// identity yet.
    node_id: Option<String>,
    /// The bucket carries a Gateway-issued `node_token` (the machine has
    /// been bound to an account at this Gateway).
    enrolled: bool,
    /// Gateway-issued credential of the bucket. Sent only to the loopback
    /// node proxy (`GET /node/info`) to prove which node owns the port; never
    /// logged or persisted anywhere else.
    node_token: Option<String>,
}

/// Pick the identity bucket out of a parsed `identity.json`.
///
/// Keys are `<id key>` (ADR-136, `gw:{gw_id}`) or a legacy normalized Gateway
/// address. `id_key` is looked up first; `addr_key` is the legacy bucket the
/// same machine would have written before ids existed (also what the Node
/// itself adopts into the id bucket on its next start).
fn identity_bucket<'a>(
    value: &'a serde_json::Value,
    id_key: &str,
    addr_key: &str,
) -> Option<&'a serde_json::Value> {
    if value.get("node_id").is_none()
        && let Some(identities) = value.get("identities").and_then(|v| v.as_object())
    {
        if let Some(bucket) = identities.get(id_key) {
            return Some(bucket);
        }
        return identities.get(addr_key).or_else(|| {
            identities.iter().find_map(|(raw_key, bucket)| {
                acowork_core::addr::canonical_gateway_key(
                    raw_key,
                    acowork_core::defaults::GATEWAY_MQTT_PORT,
                )
                .eq(addr_key)
                .then_some(bucket)
            })
        });
    }
    // Legacy flat identity file: accepted for either key of this Gateway.
    if let Some(addr) = value.get("gateway_addr").and_then(|v| v.as_str())
        && acowork_core::addr::canonical_gateway_key(
            addr,
            acowork_core::defaults::GATEWAY_MQTT_PORT,
        ) != addr_key
    {
        return None;
    }
    Some(value)
}

/// Read this machine's node identity for the active Gateway.
///
/// `id_key` (ADR-136, `gw:{gw_id}`) is what a current Node files its bucket
/// under; `addr_key` is the legacy address bucket the same machine wrote
/// before ids existed.
///
/// A missing file means a fresh machine (`Ok(default)`); an unreadable or
/// unparsable one is an error and must not be mistaken for absence.
fn read_local_node_identity(
    home: &Path,
    id_key: &str,
    addr_key: &str,
) -> Result<LocalNodeIdentity, String> {
    let path = home.join("identity.json");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LocalNodeIdentity::default());
        }
        Err(e) => return Err(format!("failed to read '{}': {e}", path.display())),
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("failed to parse '{}': {e}", path.display()))?;
    let Some(bucket) = identity_bucket(&value, id_key, addr_key) else {
        return Ok(LocalNodeIdentity::default());
    };
    let node_id = bucket
        .get("node_id")
        .and_then(|t| t.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let node_token = bucket
        .get("node_token")
        .and_then(|t| t.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    Ok(LocalNodeIdentity {
        enrolled: node_token.is_some(),
        node_token,
        node_id,
    })
}

/// Normalized Gateway key for `base_url` when the MQTT port is known.
fn gateway_key_from_base_url(base_url: &str, mqtt_port: u16) -> Result<String, String> {
    let parsed = reqwest::Url::parse(base_url)
        .map_err(|e| format!("bad gateway base_url {base_url}: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "gateway base_url has no host".to_string())?;
    Ok(acowork_core::addr::normalize_gateway_key(host, mqtt_port))
}

/// The two identity-bucket keys of one Gateway: the id key the Node writes
/// (ADR-136) and the legacy address key it may still be filed under.
fn identity_keys(
    gw_id: Option<&str>,
    mqtt_port: u16,
    base_url: &str,
) -> Result<(String, String), String> {
    let addr_key = gateway_key_from_base_url(base_url, mqtt_port)?;
    Ok((
        acowork_core::addr::gateway_bucket_key(gw_id, &addr_key),
        addr_key,
    ))
}

/// Bucket keys of the active configuration, plus the Gateway's machine id.
///
/// The MQTT port comes from the Gateway's own `/api/status` so the key matches
/// the bucket the Node writes for `--gateway host:port` (relay Gateways and
/// custom installs do not necessarily use `19875`).
async fn current_identity_keys(
    client: &crate::gateway_client::GatewayClient,
    base_url: &str,
) -> Result<(String, String), String> {
    let status = client
        .system_status()
        .await
        .map_err(|e| format!("GET /api/status failed: {e}"))?;
    identity_keys(Some(&status.gw_id), status.mqtt_port, base_url)
}

/// What is listening on this machine's Node proxy port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalNodeProbe {
    /// A node for the current Gateway bucket owns the port.
    Current,
    /// The listener positively belongs to another identity or Gateway.
    Foreign,
    /// Something may occupy the port, but the probe could not prove who owns
    /// it (a pre-`/node/info` node binary, an unenrolled node while our own
    /// bucket is still pending enrollment, a malformed reply). Never a
    /// reason to kill a process.
    Unknown,
    /// Nothing answers on the port.
    Absent,
}

/// Decide what a `GET /node/info` exchange says about the port owner.
fn classify_node_info(
    status: reqwest::StatusCode,
    identity: &LocalNodeIdentity,
    body: Option<&serde_json::Value>,
) -> LocalNodeProbe {
    if status == reqwest::StatusCode::FORBIDDEN {
        // 403 while we presented our own token: the listener rejected a
        // credential this bucket holds, so it belongs to another identity.
        // Without a token only a machine with no bucket at all can blame
        // the listener; an existing but not-yet-enrolled bucket may be our
        // own node mid-enrollment and must not be killed.
        return if identity.node_token.is_some() || identity.node_id.is_none() {
            LocalNodeProbe::Foreign
        } else {
            LocalNodeProbe::Unknown
        };
    }
    if !status.is_success() {
        // 404 from a pre-`/node/info` node binary, or any other non-2xx: not
        // proof of a foreign identity.
        return LocalNodeProbe::Unknown;
    }
    let Some(body) = body else {
        return LocalNodeProbe::Unknown;
    };
    // The bucket's node_id IS the identity: it is minted per Gateway bucket,
    // so an equal id means this listener is our node. ADR-136 dropped the
    // extra `gateway_addr` comparison — the same node is reachable over
    // several addresses now, and the address it last reported is not the
    // bucket's name anymore.
    let same_node = identity.node_id.is_some()
        && body.get("node_id").and_then(|v| v.as_str()) == identity.node_id.as_deref();
    if same_node {
        LocalNodeProbe::Current
    } else {
        LocalNodeProbe::Foreign
    }
}

/// Ask the local Node proxy who it is: `GET /node/info` with the bucket's
/// `node_token`. The node compares the token and reports its live identity,
/// so a node bound to a DIFFERENT Gateway answers `403` (→ `Foreign`)
/// instead of being mistaken for this bucket's node.
async fn probe_local_node_proxy(identity: &LocalNodeIdentity) -> LocalNodeProbe {
    let probe_url = format!(
        "http://127.0.0.1:{}/node/info",
        acowork_core::node::NODE_PROXY_PORT
    );
    let Ok(probe) = reqwest::Client::builder()
        .timeout(Duration::from_millis(500))
        .build()
    else {
        return LocalNodeProbe::Absent;
    };
    let mut request = probe.get(&probe_url);
    if let Some(token) = identity.node_token.as_deref() {
        request = request.header("X-ACowork-Node-Token", token);
    }
    let resp = match request.send().await {
        Ok(resp) => resp,
        Err(_) => return LocalNodeProbe::Absent,
    };
    let status = resp.status();
    let body = if status.is_success() {
        resp.json::<serde_json::Value>().await.ok()
    } else {
        None
    };
    classify_node_info(status, identity, body.as_ref())
}

/// Is a local node for THIS Gateway bucket already running?
///
/// Fast path: the process on the loopback proxy port identifies itself via
/// `GET /node/info` against the bucket's `node_token`; only a matching
/// `node_id` (and bucket) counts — a node serving another Gateway is not
/// this bucket's node. Fallback (fixes the old `ponytail` gap): a node whose
/// proxy failed to bind (port taken by another process) is invisible to the
/// probe but is still registered online with the Gateway — reconcile the
/// bucket's `node_id` against `GET /api/nodes` before declaring it dead, so
/// we never spawn a second process fighting over the same identity (two
/// processes re-registering the same node_id kick each other off MQTT).
async fn local_node_running(
    client: &crate::gateway_client::GatewayClient,
    base_url: &str,
    identity: &LocalNodeIdentity,
) -> bool {
    if probe_local_node_proxy(identity).await == LocalNodeProbe::Current {
        return true;
    }
    let Some(id) = identity.node_id.as_deref() else {
        return false;
    };
    let url = format!("{}/api/nodes", base_url.trim_end_matches('/'));
    let resp = match client
        .send(|| Ok(client.request(reqwest::Method::GET, &url)))
        .await
    {
        Ok(resp) => resp,
        Err(e) => {
            tracing::debug!("local_node_running: GET /api/nodes failed: {e}");
            return false;
        }
    };
    let Ok(nodes) = resp.json::<serde_json::Value>().await else {
        return false;
    };
    nodes.as_array().is_some_and(|arr| {
        arr.iter().any(|n| {
            n.get("node_id").and_then(|v| v.as_str()) == Some(id)
                && n.get("online").and_then(|v| v.as_bool()).unwrap_or(false)
        })
    })
}

/// Mint a one-time enrollment token through the Gateway HTTP API.
///
/// Shared by the local spawn path and the "start a node on another
/// machine" guide. The token is bound to the signed-in account and is
/// returned to the UI **only** when the user explicitly asks for the
/// remote-start command — never logged, never persisted.
async fn mint_enrollment_token(
    client: &crate::gateway_client::GatewayClient,
    base_url: &str,
    ttl_seconds: u64,
) -> Result<String, String> {
    let url = format!(
        "{}/api/nodes/enrollment-tokens",
        base_url.trim_end_matches('/')
    );
    let resp = client
        .send(|| {
            Ok(client
                .request(reqwest::Method::POST, &url)
                .json(&serde_json::json!({ "ttl_seconds": ttl_seconds })))
        })
        .await
        .map_err(|e| format!("enrollment-token request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("enrollment-tokens: HTTP {}", resp.status()));
    }
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("enrollment-tokens response: {e}"))?;
    body.get("token")
        .and_then(|t| t.as_str())
        .map(str::to_string)
        .ok_or_else(|| "enrollment-tokens response has no `token`".to_string())
}

/// ADR-113: everything the Desktop needs to build a copy-pasteable
/// enroll payload for a DIFFERENT machine (Android Host paste / QR, or
/// `acowork-node start` on a CLI host).
///
/// The Desktop cannot know which address is routable from that machine,
/// so `suggested_host` is only a starting point — the UI lets the user
/// edit the host and renders the final payload locally. The HTTP/MQTT
/// ports and enrollment token are real values from this Gateway, not
/// placeholders.
#[derive(Debug, Clone, Serialize)]
pub struct RemoteNodeCommand {
    pub mqtt_port: u16,
    /// Gateway HTTP port — Android Host dials this, not MQTT.
    pub http_port: u16,
    pub token: String,
    pub token_ttl_seconds: u64,
    pub suggested_host: String,
}

#[tauri::command]
pub async fn build_remote_node_command(
    state: tauri::State<'_, AppState>,
) -> Result<RemoteNodeCommand, String> {
    const TTL_SECONDS: u64 = 3600;
    let client = state.gateway.read().await;
    let base_url = client.base_url().to_string();
    let parsed = reqwest::Url::parse(&base_url)
        .map_err(|e| format!("bad gateway base_url {base_url}: {e}"))?;
    let suggested_host = parsed.host_str().unwrap_or("127.0.0.1").to_string();
    let http_port = parsed.port().unwrap_or(19876);
    let status = client
        .system_status()
        .await
        .map_err(|e| format!("GET /api/status failed: {e}"))?;
    let token = mint_enrollment_token(&client, &base_url, TTL_SECONDS).await?;
    Ok(RemoteNodeCommand {
        mqtt_port: status.mqtt_port,
        http_port,
        token,
        token_ttl_seconds: TTL_SECONDS,
        suggested_host,
    })
}

/// ADR-087: "Create local Node" — spawn an `acowork-node` Agent on this
/// machine, owned by the signed-in user.
///
/// The enrollment token is minted through the Gateway HTTP API (bound to
/// the caller's account) and handed to the child via argv — it never
/// surfaces in the UI, config files, or logs. Idempotent: a machine that
/// is already enrolled (`identity.json` carries a `node_token`) skips the
/// token step; the spawn just reconnects.
///
/// Identity is bucketed per Gateway: `enrolled` / `node_id` come from the
/// bucket of the *current* Gateway only, so a token issued by another
/// Gateway never suppresses enrollment here.
///
/// `silent` marks the Desktop's auto-start path (remote mode, resume an
/// existing enrollment after launch). A silent call on a NOT-yet-enrolled
/// machine returns `skipped_not_enrolled` instead of minting a token:
/// first-time enrollment binds an account-level resource and leaves a
/// persistent daemon on the machine — that stays an explicit user action
/// (the launch dialog / menu button).
#[tauri::command]
pub async fn create_local_node(
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
    silent: Option<bool>,
) -> Result<serde_json::Value, String> {
    let node_bin = find_bundled_binary(&app_handle, "acowork-node")?;
    let home = acowork_core::node::default_node_home();

    let client = state.gateway.read().await;
    let base_url = client.base_url().to_string();

    let parsed = reqwest::Url::parse(&base_url)
        .map_err(|e| format!("bad gateway base_url {base_url}: {e}"))?;
    let mqtt_host = parsed
        .host_str()
        .ok_or_else(|| "gateway base_url has no host".to_string())?
        .to_string();
    let status = client
        .system_status()
        .await
        .map_err(|e| format!("GET /api/status failed: {e}"))?;
    // ADR-134: the ONLY reason a Node needs the outbound `/node-tunnel` reverse
    // tunnel is that this machine reaches the Gateway over the relay (which
    // publishes 443 only, so `:19875` is unreachable and `:19900` cannot be
    // dialled back). The Gateway knows how the request arrived and says so in
    // `/api/status.remote_origin` — no guessing from the URL's shape, so a LAN
    // address stays on plain MQTT + HTTP (the tunnel is opt-in, not default).
    let tunnel_url = if status.remote_origin {
        tunnel_url_for(&parsed)
    } else {
        None
    };
    // Identity is keyed per Gateway by its machine id (ADR-136): the same
    // Gateway reached over loopback, LAN or relay is one bucket, so a node
    // enrolled over one path is reused over the others.
    let (id_key, addr_key) = identity_keys(Some(&status.gw_id), status.mqtt_port, &base_url)?;
    // An unreadable identity is an error, not a fresh machine: treating it
    // as absent would fall through to spawning and could kill the healthy
    // node that owns the bucket.
    let identity = read_local_node_identity(&home, &id_key, &addr_key)
        .map_err(|e| format!("cannot read node identity for {id_key}: {e}"))?;
    let enrolled = identity.enrolled;

    // Dedup: never spawn a second node for the same identity.
    //
    // ADR-113: this is a protocol-state question, not a process-table one.
    // A node started by the Gateway (or the CLI) shares this machine's
    // `identity.json`, so `local_node_id` is the id it will announce. On a
    // cold start that announcement can land a few hundred ms after our
    // first read of `GET /api/nodes`; spawning on that stale empty result
    // creates a SECOND process for the SAME node id (two workers fighting
    // over the proxy port and the MQTT client id). When the identity is
    // already known, give the protocol view a short convergence window
    // before deciding. A truly absent node still starts without delay —
    // a fresh machine has no `identity.json`, hence no window.
    let dedup_window = if identity.node_id.is_some() {
        LOCAL_NODE_DEDUP_WINDOW
    } else {
        std::time::Duration::ZERO
    };
    let deadline = std::time::Instant::now() + dedup_window;
    loop {
        if local_node_running(&client, &base_url, &identity).await {
            tracing::info!(
                "ADR-087: create_local_node — a local node is already running, skipping spawn"
            );
            return Ok(serde_json::json!({ "already_running": true }));
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    if silent.unwrap_or(false) && !enrolled {
        tracing::info!(
            "ADR-087: create_local_node(silent) — machine not enrolled yet, leaving first-run to the UI"
        );
        return Ok(serde_json::json!({ "skipped_not_enrolled": true }));
    }

    // A foreign local Gateway/Node stack owns the shared ports. Never
    // silently kill it here — the UI must confirm via
    // `stop_local_gateway_stack` first (otherwise a supervising local
    // Gateway respawns its Node and the two fight over :19900).
    let stack = probe_local_gateway_stack_inner(&client, &base_url, &status.gw_id).await?;
    if stack.occupied {
        return Err(LOCAL_STACK_OCCUPIED.to_string());
    }

    let token = if enrolled {
        None
    } else {
        Some(mint_enrollment_token(&client, &base_url, 3600).await?)
    };

    let mut command = std::process::Command::new(&node_bin);
    command
        .arg("start")
        .arg("--gateway")
        .arg(format!("{mqtt_host}:{}", status.mqtt_port));
    // ADR-136: the node files its identity under the Gateway's machine id, so
    // the bucket survives reaching the same Gateway through another address.
    if !status.gw_id.is_empty() {
        command.arg("--gw-id").arg(&status.gw_id);
    }
    if let Some(url) = tunnel_url.as_deref() {
        command.arg("--gateway-tunnel").arg(url);
    }
    command.arg("--home").arg(&home);
    if let Some(t) = token.as_deref() {
        command.arg("--token").arg(t);
    }
    // Console-window suppression, mirrored by the Gateway's own
    // `spawn_node_child`: the node is a console binary; a flashing
    // terminal from a desktop app is noise. Both spawn sites also null
    // all three std handles — an inherited console stdin handle makes
    // the node's fresh-machine interactive enrollment block forever
    // (see node_manager.rs `spawn_node_child`).
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let child = command
        .spawn()
        .map_err(|e| format!("spawn acowork-node: {e}"))?;
    let pid = child.id();
    // Detached: the node outlives this command (and the Desktop process);
    // nobody reaps it, so forget the handle.
    std::mem::forget(child);
    tracing::info!(pid, enrolled, "ADR-087: local node started from Desktop");
    Ok(serde_json::json!({ "pid": pid, "was_enrolled": enrolled }))
}

/// ADR-134: the `/node-tunnel` URL for a Gateway base URL — the URL's **shape**
/// only: `https` → `wss`, `http` → `ws`, an explicit port kept, path always
/// `/node-tunnel`.
///
/// Whether the Node uses the tunnel at all is NOT decided here. That answer is
/// the Gateway's (`/api/status.remote_origin`): a machine that reaches the
/// Gateway over the relay has no other data path (the relay publishes 443, so
/// `:19875` is unreachable and `:19900` cannot be dialled back), while a
/// directly-reached one stays on plain MQTT + HTTP.
fn tunnel_url_for(gateway_base_url: &reqwest::Url) -> Option<String> {
    const TUNNEL_PATH: &str = "/node-tunnel";
    let host = gateway_base_url.host_str()?;
    let scheme = match gateway_base_url.scheme() {
        "https" => "wss",
        "http" => "ws",
        _ => return None,
    };
    let mut url = format!("{scheme}://{host}");
    if let Some(port) = gateway_base_url.port() {
        url.push_str(&format!(":{port}"));
    }
    url.push_str(TUNNEL_PATH);
    Some(url)
}

/// ADR-087 follow-up: read-only local-node state for the Desktop launch
/// prompt (`LocalNodeLaunchPrompt`) and the session bootstrap.
///
/// Every field describes THIS machine's identity bucket for the *current*
/// Gateway (identity.json is keyed by Gateway address). `enrolled` — the
/// bucket carries a Gateway-issued `node_token` (bound to an account).
/// `running` — a node for this bucket is alive (proxy `/node/info` or
/// Gateway node-list reconciliation). `node_id` — this bucket's routing
/// key, the id the session bootstrap claims (ADR-087 D7). Deliberately
/// does NOT touch the bundled binary: the banner needs the state before
/// any spawn decision.
#[tauri::command]
pub async fn local_node_status(
    state: tauri::State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let home = acowork_core::node::default_node_home();
    let client = state.gateway.read().await;
    let base_url = client.base_url().to_string();
    // `/api/status` is advisory here: when the Gateway is briefly unreachable
    // the default MQTT port still resolves the local/LAN bucket, so callers
    // (session claim, node self-update) keep seeing the persisted identity
    // instead of a transient failure reading as "fresh machine".
    let keys = match current_identity_keys(&client, &base_url).await {
        Ok(keys) => Some(keys),
        Err(e) => {
            tracing::debug!(
                "local_node_status: /api/status unavailable ({e}); using default MQTT port"
            );
            gateway_key_from_base_url(&base_url, defaults::GATEWAY_MQTT_PORT)
                .ok()
                .map(|addr_key| (addr_key.clone(), addr_key))
        }
    };
    let (identity, running) = match keys {
        Some((id_key, addr_key)) => {
            let identity =
                read_local_node_identity(&home, &id_key, &addr_key).unwrap_or_else(|e| {
                    tracing::debug!("local_node_status: {e}");
                    LocalNodeIdentity::default()
                });
            let running = local_node_running(&client, &base_url, &identity).await;
            (identity, running)
        }
        None => (LocalNodeIdentity::default(), false),
    };
    // `node_id` is what the session bootstrap claims (ADR-087 D7): the
    // Gateway spawns this node before anyone signs in, so it enrolls
    // ownerless and stays admin-only until an account takes it.
    Ok(serde_json::json!({
        "enrolled": identity.enrolled,
        "running": running,
        "node_id": identity.node_id
    }))
}

/// One-shot health probe used inside `spawn_gateway` to detect a Gateway
/// already listening on the default port (e.g. orphaned by a previous
/// crash). Returns `true` as soon as `/health` responds once; returns
/// `false` on any error or timeout. Intentionally short timeout to keep
/// the spawn path snappy.
async fn is_gateway_reachable(base_url: &str) -> bool {
    let health_url = format!("{}/health", base_url);
    let probe = reqwest::Client::builder()
        .timeout(Duration::from_millis(300))
        .build();
    let Ok(client) = probe else {
        tracing::warn!("is_gateway_reachable: failed to build probe client");
        return false;
    };
    match client.get(&health_url).send().await {
        Ok(resp) if resp.status().is_success() => true,
        Ok(resp) => {
            tracing::warn!(
                "is_gateway_reachable: {} returned HTTP {}",
                base_url,
                resp.status()
            );
            false
        }
        Err(e) => {
            tracing::warn!("is_gateway_reachable: {} probe send error: {e:?}", base_url);
            false
        }
    }
}

/// Stable error token from [`create_local_node`] when a foreign local
/// Gateway/Node stack still owns this machine's ports. The frontend matches
/// on this exact string before showing the claim dialog.
pub const LOCAL_STACK_OCCUPIED: &str = "local_stack_occupied";

/// Result of [`probe_local_gateway_stack`]: whether this machine's local
/// Gateway/Node stack conflicts with the Desktop's current Gateway.
#[derive(Debug, Clone, Serialize)]
pub struct LocalGatewayStackProbe {
    /// True when the UI must stop the local stack before spawning a Node
    /// for the currently connected Gateway.
    pub occupied: bool,
    /// A Gateway answered on loopback `:19876`.
    pub gateway_running: bool,
    /// An `acowork-node` is listening on `:19900`.
    pub node_running: bool,
    /// `gw_id` from the loopback Gateway, when reachable.
    pub local_gw_id: Option<String>,
    /// `gw_id` of the Gateway Desktop is connected to.
    pub target_gw_id: Option<String>,
}

/// Outcome of [`stop_local_gateway_stack`].
#[derive(Debug, Clone, Serialize)]
pub struct LocalGatewayStackStopResult {
    pub gateway_pids: Vec<u32>,
    pub node_pids: Vec<u32>,
}

/// Probe whether a local Gateway/Node stack blocks claiming this machine
/// for the currently connected Gateway.
#[tauri::command]
pub async fn probe_local_gateway_stack(
    state: tauri::State<'_, AppState>,
) -> Result<LocalGatewayStackProbe, String> {
    let client = state.gateway.read().await;
    let base_url = client.base_url().to_string();
    let target_gw_id = client
        .system_status()
        .await
        .ok()
        .map(|s| s.gw_id)
        .filter(|id| !id.is_empty());
    probe_local_gateway_stack_inner(&client, &base_url, target_gw_id.as_deref().unwrap_or(""))
        .await
}

/// Stop the local Gateway and its bound Node together so this machine can
/// enroll under the Desktop's current (typically remote) Gateway.
///
/// Kill order: owned Desktop child (if any) → any `acowork-gateway` on the
/// canonical HTTP port → remaining `acowork-node` on the proxy port. The
/// Gateway goes first so its supervisor cannot respawn the Node.
#[tauri::command]
pub async fn stop_local_gateway_stack(
    state: tauri::State<'_, AppState>,
) -> Result<LocalGatewayStackStopResult, String> {
    let mut gateway_pids = Vec::new();

    {
        let mut proc = state.gateway_process.lock().await;
        if let Some(child) = proc.take() {
            let pid = child.id();
            tracing::info!(pid, "stop_local_gateway_stack: stopping owned Gateway");
            crate::process_stop::stop_gateway_process(pid);
            let mut child = child;
            let _ = child.wait();
            gateway_pids.push(pid);
        }
    }

    let loopback_up = fetch_loopback_gateway_status().await.is_some();
    let foreign_gw =
        match image_pids_listening_on(defaults::GATEWAY_HTTP_PORT, "acowork-gateway") {
            Ok(pids) => pids,
            Err(e) if loopback_up => {
                // A Gateway still answers on loopback but we cannot name its
                // PID — refusing to report success (a silent miss lets the
                // supervisor respawn the Node after we sweep :19900).
                return Err(format!(
                    "could not resolve acowork-gateway PIDs on :{} while loopback Gateway is still up: {e}",
                    defaults::GATEWAY_HTTP_PORT
                ));
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "stop_local_gateway_stack: could not resolve Gateway PIDs on :{}",
                    defaults::GATEWAY_HTTP_PORT
                );
                Vec::new()
            }
        };
    for pid in &foreign_gw {
        if gateway_pids.contains(pid) {
            continue;
        }
        tracing::info!(pid, "stop_local_gateway_stack: stopping loopback Gateway");
        crate::process_stop::stop_gateway_pid(*pid);
        gateway_pids.push(*pid);
    }
    if !foreign_gw.is_empty() || loopback_up {
        // Windows: Gateway-spawned Node is often re-parented out of the
        // process tree; sweep sidecars by image name after the tree kill.
        #[cfg(target_os = "windows")]
        crate::process_stop::reap_sidecars();
        // SIGINT (Unix) / tree kill is async — wait until loopback :19876
        // no longer answers, otherwise the Gateway supervisor can respawn
        // a Node after we clear :19900.
        wait_loopback_gateway_gone(Duration::from_secs(5)).await?;
    }

    let node_pids = match terminate_local_node_pids() {
        Ok(pids) => pids,
        Err(e) => {
            // Port empty or already cleared by the sidecar sweep — not fatal.
            tracing::debug!(error = %e, "stop_local_gateway_stack: node cleanup");
            Vec::new()
        }
    };

    tracing::info!(
        gateway_pids = ?gateway_pids,
        node_pids = ?node_pids,
        "stop_local_gateway_stack: local stack released"
    );
    Ok(LocalGatewayStackStopResult {
        gateway_pids,
        node_pids,
    })
}

/// Shared probe used by the public command and by [`create_local_node`].
async fn probe_local_gateway_stack_inner(
    client: &crate::gateway_client::GatewayClient,
    base_url: &str,
    target_gw_id: &str,
) -> Result<LocalGatewayStackProbe, String> {
    let local = fetch_loopback_gateway_status().await;
    let gateway_running = local.is_some();
    let local_gw_id = local
        .as_ref()
        .map(|s| s.gw_id.clone())
        .filter(|id| !id.is_empty());
    let target = if target_gw_id.is_empty() {
        None
    } else {
        Some(target_gw_id.to_string())
    };

    let mqtt_port = client
        .system_status()
        .await
        .map(|s| s.mqtt_port)
        .unwrap_or(defaults::GATEWAY_MQTT_PORT);
    let (id_key, addr_key) = identity_keys(target.as_deref(), mqtt_port, base_url)?;
    let home = acowork_core::node::default_node_home();
    let identity = read_local_node_identity(&home, &id_key, &addr_key).unwrap_or_default();
    let node_probe = probe_local_node_proxy(&identity).await;
    let node_pids = image_pids_listening_on(
        acowork_core::node::NODE_PROXY_PORT,
        "acowork-node",
    )
    .unwrap_or_default();
    let node_running = !node_pids.is_empty()
        || matches!(
            node_probe,
            LocalNodeProbe::Current | LocalNodeProbe::Foreign
        );

    let node_listeners = !node_pids.is_empty();
    Ok(LocalGatewayStackProbe {
        occupied: stack_is_occupied(
            local_gw_id.as_deref(),
            target.as_deref(),
            gateway_running,
            node_probe,
            node_listeners,
        ),
        gateway_running,
        node_running,
        local_gw_id,
        target_gw_id: target,
    })
}

/// Pure occupancy rule: same `gw_id` → clear; otherwise any local Gateway,
/// a Foreign Node, or a live `acowork-node` listener that is not proven
/// Current blocks claiming this machine (Absent/Unknown + PIDs still occupy
/// `:19900` and must not be double-spawned onto).
fn stack_is_occupied(
    local_gw_id: Option<&str>,
    target_gw_id: Option<&str>,
    gateway_running: bool,
    node_probe: LocalNodeProbe,
    node_listeners: bool,
) -> bool {
    match (
        local_gw_id.filter(|s| !s.is_empty()),
        target_gw_id.filter(|s| !s.is_empty()),
    ) {
        (Some(local), Some(target)) if local == target => return false,
        _ => {}
    }
    if gateway_running {
        return true;
    }
    if matches!(node_probe, LocalNodeProbe::Foreign) {
        return true;
    }
    node_listeners && node_probe != LocalNodeProbe::Current
}

/// Poll until loopback `:GATEWAY_HTTP_PORT` no longer serves `/api/status`
/// and no `acowork-gateway` listeners remain — or fail after `timeout`.
async fn wait_loopback_gateway_gone(timeout: Duration) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let status_up = fetch_loopback_gateway_status().await.is_some();
        let pids = image_pids_listening_on(defaults::GATEWAY_HTTP_PORT, "acowork-gateway")
            .unwrap_or_default();
        if !status_up && pids.is_empty() {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "local Gateway did not exit within {}ms (status_up={status_up}, pids={pids:?})",
                timeout.as_millis()
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Poll until the Node proxy port has no listeners — or fail after `timeout`.
///
/// Used after clearing a leftover ADR-087 Node before an owned Gateway spawn
/// so the new supervised Node does not race a dying listener on `:19900`.
async fn wait_node_proxy_port_gone(timeout: Duration) -> Result<(), String> {
    let port = acowork_core::node::NODE_PROXY_PORT;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let pids = pids_listening_on(port);
        if pids.is_empty() {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "Node proxy :{port} did not clear within {}ms (pids={pids:?})",
                timeout.as_millis()
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[derive(Debug, Clone)]
struct LoopbackGatewayStatus {
    gw_id: String,
}

/// `GET http://127.0.0.1:{GATEWAY_HTTP_PORT}/api/status` — independent of
/// the Desktop's configured base URL (which may be a remote Gateway).
async fn fetch_loopback_gateway_status() -> Option<LoopbackGatewayStatus> {
    let url = format!(
        "http://127.0.0.1:{}/api/status",
        defaults::GATEWAY_HTTP_PORT
    );
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(400))
        .build()
        .ok()?;
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    let gw_id = body
        .get("gw_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Some(LoopbackGatewayStatus { gw_id })
}

/// Inspect the default Node proxy port and return only listeners whose
/// executable is `acowork-node`. Other processes on the port are never killed.
#[tauri::command]
pub fn inspect_local_node_process() -> Result<Vec<u32>, String> {
    image_pids_listening_on(acowork_core::node::NODE_PROXY_PORT, "acowork-node")
}

/// Stop Node listeners after frontend confirmation. Re-resolve and validate
/// immediately before termination so a changed port owner is not killed.
#[tauri::command]
pub fn stop_local_node_process() -> Result<Vec<u32>, String> {
    terminate_local_node_pids()
}

/// Kill the verified `acowork-node` PIDs listening on the Node proxy port.
/// Returns the killed PIDs; never touches another executable's process.
fn terminate_local_node_pids() -> Result<Vec<u32>, String> {
    let pids = image_pids_listening_on(acowork_core::node::NODE_PROXY_PORT, "acowork-node")?;
    for pid in &pids {
        #[cfg(target_os = "windows")]
        let result = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output();
        #[cfg(not(target_os = "windows"))]
        let result = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .output();
        match result {
            Ok(output) if output.status.success() => {}
            Ok(output) => {
                return Err(format!(
                    "failed to stop acowork-node pid {pid}: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            Err(error) => return Err(format!("failed to stop acowork-node pid {pid}: {error}")),
        }
    }
    Ok(pids)
}

/// Listeners on `port` whose executable matches `image_stem` (`acowork-node`,
/// `acowork-gateway`, …). A foreign process on the port is an error — never
/// returned as a kill target.
fn image_pids_listening_on(port: u16, image_stem: &str) -> Result<Vec<u32>, String> {
    #[cfg(target_os = "windows")]
    let pids = {
        let output = std::process::Command::new("netstat")
            .args(["-ano"])
            .output()
            .map_err(|e| format!("netstat failed while checking port {port}: {e}"))?;
        if !output.status.success() {
            return Err(format!("netstat failed while checking port {port}"));
        }
        parse_netstat_listeners(&String::from_utf8_lossy(&output.stdout), port)
    };
    #[cfg(not(target_os = "windows"))]
    let pids = {
        let output = std::process::Command::new("lsof")
            .args(["-nP", "-t", &format!("-iTCP:{port}"), "-sTCP:LISTEN"])
            .output()
            .map_err(|e| format!("lsof failed while checking port {port}: {e}"))?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.trim().parse::<u32>().ok())
            .collect::<Vec<_>>()
    };

    let exe = format!("{image_stem}.exe");
    let mut matched = Vec::new();
    for pid in pids {
        let name = process_image_name(pid)?;
        if name.eq_ignore_ascii_case(image_stem) || name.eq_ignore_ascii_case(&exe) {
            matched.push(pid);
        } else {
            return Err(format!(
                "port {port} is occupied by PID {pid} ({name}), not {image_stem}; refusing to stop it"
            ));
        }
    }
    matched.sort_unstable();
    matched.dedup();
    Ok(matched)
}

fn process_image_name(pid: u32) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    let output = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output();
    #[cfg(not(target_os = "windows"))]
    let output = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output();
    let output = output.map_err(|e| format!("failed to inspect process {pid}: {e}"))?;
    if !output.status.success() {
        return Err(format!("failed to inspect process {pid}"));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let name = stdout
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .split(',')
        .next()
        .unwrap_or_default()
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_string();
    Ok(name)
}

/// Parse `netstat -ano` output, matching the local-address port exactly.
///
/// Only reachable from the Windows branch of [`image_pids_listening_on`]; the
/// unit test runs on every host, so the parser itself stays un-cfg'd and is
/// simply exempt from the dead-code lint where nothing calls it.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_netstat_listeners(output: &str, port: u16) -> Vec<u32> {
    output
        .lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            if fields.len() < 5 || fields[0] != "TCP" || fields[3] != "LISTENING" {
                return None;
            }
            let local_port = fields[1].rsplit_once(':')?.1.parse::<u16>().ok()?;
            if local_port != port {
                return None;
            }
            fields[4].parse().ok()
        })
        .collect()
}

/// Check if a child process output indicates it is alive.
/// Whether the spawned Gateway child is still running.
///
/// `Child::id()` always returns the spawn-time PID, even after the process
/// exits and is reaped — it can never prove liveness. `try_wait` can:
/// `Ok(None)` means the OS still has the process running. Note this only
/// covers a DEAD child; a child that is alive but hung (never bound its
/// port) is not detected here — the port-holder grace window in
/// `spawn_gateway` step 2b and the bootstrap timeout are the guards for
/// that shape.
fn child_process_is_alive(child: &mut std::process::Child) -> bool {
    matches!(child.try_wait(), Ok(None))
}

/// Resolve the PIDs of every process listening on a TCP port, regardless of
/// which executable owns it. Windows reads `netstat -ano` (the only built-in
/// way to map port → PID); Unix reads `lsof -t`.
///
/// A failed query returns an empty list rather than an error: callers use
/// "no listeners" as their pass condition, so a missing tool must not abort
/// the boot path. Callers that go on to KILL these PIDs must not use this —
/// they need [`image_pids_listening_on`], which refuses a foreign owner.
#[cfg(target_os = "windows")]
fn pids_listening_on(port: u16) -> Vec<u32> {
    let Ok(output) = std::process::Command::new("netstat")
        .args(["-ano"])
        .output()
    else {
        tracing::warn!("netstat failed — cannot resolve PID for port {}", port);
        return Vec::new();
    };
    let needle = format!(":{} ", port);
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            if !line.contains("LISTENING") || !line.contains(&needle) {
                return None;
            }
            line.split_whitespace().last()?.parse().ok()
        })
        .collect()
}

#[cfg(not(target_os = "windows"))]
fn pids_listening_on(port: u16) -> Vec<u32> {
    let Ok(output) = std::process::Command::new("lsof")
        .args(["-nP", "-t", &format!("-iTCP:{port}"), "-sTCP:LISTEN"])
        .output()
    else {
        tracing::warn!("lsof failed — cannot resolve PID for port {}", port);
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .collect()
}

/// Kill any stale local Gateway process left from a previous Desktop App run.
///
/// This is only safe to call when we KNOW we're in local mode (and therefore
/// are about to spawn a new child Gateway that needs the default port).
/// All call sites go through [`spawn_gateway`], which is itself only reachable
/// from `init_local_gateway` / `start_local_gateway`, both of which check
/// `gateway_mode == Local` first.
fn kill_stale_gateway_process() {
    #[cfg(target_os = "windows")]
    {
        // Kill only the process(es) actually holding the Gateway HTTP
        // port — never `taskkill /IM acowork-gateway.exe`, which would
        // also kill a healthy Gateway started outside Tauri that we are
        // about to reuse (the reachability probe already returned false,
        // so anything on the port here is genuinely stale).
        let stale_pids = pids_listening_on(defaults::GATEWAY_HTTP_PORT);
        if stale_pids.is_empty() {
            return;
        }
        tracing::info!(
            pids = ?stale_pids,
            "Killing stale Gateway process(es) holding port {}",
            defaults::GATEWAY_HTTP_PORT
        );
        for pid in stale_pids {
            let output = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .output();
            match output {
                Ok(o) if o.status.success() => {
                    tracing::info!(
                        "Killed stale Gateway process (pid {}) from previous run",
                        pid
                    );
                }
                _ => {
                    tracing::warn!("Failed to kill stale Gateway process (pid {})", pid);
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let output = std::process::Command::new("pkill")
            .args(["-f", "acowork-gateway"])
            .output();
        match output {
            Ok(o) if o.status.success() => {
                tracing::info!("Killed stale Gateway process from previous run");
            }
            _ => {
                // No stale process found
            }
        }
    }
}

// ============================================================================
// MQTT broker debug controls (ADR-XXX)
// ============================================================================
//
// These commands proxy to the Gateway's debug HTTP endpoints
// (`POST /api/debug/mqtt/{shutdown,start}`) so the frontend status bar
// can exercise the MQTT reconnect path without DevTools. They are
// idempotent and only do anything when the local Gateway is running
// in the standard configuration.
// ============================================================================

#[derive(Debug, Serialize)]
pub struct MqttDebugResponse {
    pub ok: bool,
    pub message: String,
}

async fn call_mqtt_debug_endpoint(
    state: tauri::State<'_, AppState>,
    action: &str,
) -> Result<MqttDebugResponse, String> {
    // Routed through `GatewayClient` so the request carries the account
    // credentials and the transparent 401 replay (ADR-076 §决策 3) — this
    // debug endpoint is not a public Gateway path.
    let gw = state.gateway.read().await;
    let url = format!("{}/api/debug/mqtt/{}", gw.base_url(), action);
    let resp = gw
        .send(|| Ok(gw.request(reqwest::Method::POST, &url)))
        .await
        .map_err(|e| format!("Gateway unreachable at {}: {}", url, e))?;
    drop(gw);

    let status = resp.status();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let body_bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed to read Gateway response body: {}", e))?;
    tracing::info!(
        action,
        %status,
        content_type = %content_type,
        body_len = body_bytes.len(),
        body_preview = %String::from_utf8_lossy(&body_bytes[..body_bytes.len().min(256)]),
        "MQTT debug endpoint raw response"
    );
    // Try to parse as JSON first. If that fails (e.g. axum returned a
    // text/plain error page from a panic), fall back to treating the
    // body as a plain-text error message so the user still sees what
    // went wrong.
    let body: serde_json::Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(parse_err) => {
            let text = String::from_utf8_lossy(&body_bytes);
            return Err(format!(
                "Gateway returned non-JSON response (status={}, content-type={:?}, body_len={}): {} | body: {}",
                status,
                content_type,
                body_bytes.len(),
                parse_err,
                if text.len() > 200 {
                    &text[..200]
                } else {
                    &text
                },
            ));
        }
    };

    let ok = status.is_success() && body.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let message = body
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("(no message)")
        .to_string();

    tracing::info!(action, ok, %status, "MQTT debug endpoint returned: {}", message);
    Ok(MqttDebugResponse { ok, message })
}

/// `POST /api/debug/mqtt/shutdown` — gracefully stop the broker.
#[tauri::command]
pub async fn debug_mqtt_shutdown(
    state: tauri::State<'_, AppState>,
) -> Result<MqttDebugResponse, String> {
    call_mqtt_debug_endpoint(state, "shutdown").await
}

/// `POST /api/debug/mqtt/start` — restart the broker.
#[tauri::command]
pub async fn debug_mqtt_start(
    state: tauri::State<'_, AppState>,
) -> Result<MqttDebugResponse, String> {
    call_mqtt_debug_endpoint(state, "start").await
}

#[cfg(test)]
mod local_node_identity_tests {
    use super::{
        LocalNodeIdentity, LocalNodeProbe, classify_node_info, identity_keys,
        parse_netstat_listeners, read_local_node_identity, stack_is_occupied,
    };
    use std::path::PathBuf;

    const KEY: &str = "127.0.0.1:19875";

    /// Create an isolated temp dir for one case; the dir name doubles as
    /// the uniqueness guard (no tempfile dev-dependency in this crate).
    fn scratch_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("acowork-localnode-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn netstat_listener_parse_matches_exact_port_and_state() {
        let output = "  TCP    0.0.0.0:19900   0.0.0.0:0   LISTENING   1234\n  TCP    0.0.0.0:119900  0.0.0.0:0   LISTENING   5678\n  TCP    127.0.0.1:19900 127.0.0.1:1 ESTABLISHED 9999\n  TCP    [::]:19900      [::]:0      LISTENING   42\n";
        assert_eq!(parse_netstat_listeners(output, 19900), vec![1234, 42]);
    }

    #[test]
    fn stack_occupancy_same_gateway_is_never_occupied() {
        assert!(!stack_is_occupied(
            Some("gw-a"),
            Some("gw-a"),
            true,
            LocalNodeProbe::Current,
            true,
        ));
        assert!(!stack_is_occupied(
            Some("gw-a"),
            Some("gw-a"),
            true,
            LocalNodeProbe::Foreign,
            true,
        ));
    }

    #[test]
    fn stack_occupancy_foreign_gateway_or_node_blocks() {
        assert!(stack_is_occupied(
            Some("gw-local"),
            Some("gw-remote"),
            true,
            LocalNodeProbe::Absent,
            false,
        ));
        assert!(stack_is_occupied(
            None,
            Some("gw-remote"),
            false,
            LocalNodeProbe::Foreign,
            false,
        ));
        // Live listeners with Absent/Unknown still occupy :19900.
        assert!(stack_is_occupied(
            None,
            Some("gw-remote"),
            false,
            LocalNodeProbe::Absent,
            true,
        ));
        assert!(stack_is_occupied(
            None,
            Some("gw-remote"),
            false,
            LocalNodeProbe::Unknown,
            true,
        ));
        assert!(!stack_is_occupied(
            None,
            Some("gw-remote"),
            false,
            LocalNodeProbe::Absent,
            false,
        ));
        assert!(!stack_is_occupied(
            None,
            Some("gw-remote"),
            false,
            LocalNodeProbe::Current,
            true,
        ));
    }

    #[test]
    fn missing_identity_is_unenrolled_without_id() {
        let dir = scratch_dir("missing");
        assert_eq!(
            read_local_node_identity(&dir, KEY, KEY).unwrap(),
            LocalNodeIdentity::default()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unparsable_identity_is_an_error_not_absence() {
        let dir = scratch_dir("garbage");
        std::fs::write(dir.join("identity.json"), b"not json").unwrap();
        assert!(
            read_local_node_identity(&dir, KEY, KEY).is_err(),
            "an unreadable identity must not read as a fresh machine"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn identity_without_token_is_created_not_enrolled() {
        let dir = scratch_dir("notoken");
        std::fs::write(
            dir.join("identity.json"),
            br#"{"node_id":"abc-123","node_name":"box","created_at":"2026-01-01T00:00:00Z","enrollment":"created"}"#,
        )
        .unwrap();
        let identity = read_local_node_identity(&dir, KEY, KEY).unwrap();
        assert_eq!(identity.node_id.as_deref(), Some("abc-123"));
        assert!(!identity.enrolled);
        assert_eq!(identity.node_token, None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn identity_with_token_is_enrolled() {
        let dir = scratch_dir("token");
        std::fs::write(
            dir.join("identity.json"),
            br#"{"node_id":"abc-123","node_name":"box","node_token":"tok","created_at":"2026-01-01T00:00:00Z","enrollment":"enrolled"}"#,
        )
        .unwrap();
        let identity = read_local_node_identity(&dir, KEY, KEY).unwrap();
        assert_eq!(identity.node_id.as_deref(), Some("abc-123"));
        assert!(identity.enrolled);
        assert_eq!(identity.node_token.as_deref(), Some("tok"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_token_string_counts_as_not_enrolled() {
        let dir = scratch_dir("emptytoken");
        std::fs::write(
            dir.join("identity.json"),
            br#"{"node_id":"abc-123","node_name":"box","node_token":"","created_at":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        let identity = read_local_node_identity(&dir, KEY, KEY).unwrap();
        assert!(!identity.enrolled);
        assert_eq!(identity.node_token, None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn v2_identity_buckets_are_selected_by_gateway_key() {
        let dir = scratch_dir("v2buckets");
        std::fs::write(
            dir.join("identity.json"),
            br#"{
                "version": 2,
                "identities": {
                    "127.0.0.1:19875": {
                        "node_id": "local-id", "node_name": "box", "node_token": "local-tok",
                        "gateway_addr": "127.0.0.1:19875"
                    },
                    "relay.example.com:19875": {
                        "node_id": "relay-id", "node_name": "box",
                        "gateway_addr": "relay.example.com:19875"
                    }
                }
            }"#,
        )
        .unwrap();
        let local = read_local_node_identity(&dir, "127.0.0.1:19875", "127.0.0.1:19875").unwrap();
        assert_eq!(local.node_id.as_deref(), Some("local-id"));
        assert_eq!(local.node_token.as_deref(), Some("local-tok"));
        assert!(local.enrolled);

        let relay =
            read_local_node_identity(&dir, "relay.example.com:19875", "relay.example.com:19875")
                .unwrap();
        assert_eq!(relay.node_id.as_deref(), Some("relay-id"));
        assert!(!relay.enrolled);
        assert_eq!(relay.node_token, None);

        // A Gateway with no bucket yet reads as a fresh machine.
        assert_eq!(
            read_local_node_identity(&dir, "10.0.0.9:19875", "10.0.0.9:19875").unwrap(),
            LocalNodeIdentity::default()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn v2_bucket_keys_match_after_canonicalization() {
        let dir = scratch_dir("v2canon");
        std::fs::write(
            dir.join("identity.json"),
            br#"{"version":2,"identities":{"LocalHost:19875":{"node_id":"canon-id","node_name":"box","gateway_addr":"localhost:19875"}}}"#,
        )
        .unwrap();
        assert_eq!(
            read_local_node_identity(&dir, KEY, KEY)
                .unwrap()
                .node_id
                .as_deref(),
            Some("canon-id")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn legacy_flat_identity_belongs_to_its_gateway_only() {
        let dir = scratch_dir("legacygw");
        std::fs::write(
            dir.join("identity.json"),
            br#"{"node_id":"relay-id","node_token":"relay-tok","gateway_addr":"relay.example.com:19875"}"#,
        )
        .unwrap();
        // The flat file names a different Gateway → not this bucket.
        assert_eq!(
            read_local_node_identity(&dir, KEY, KEY).unwrap(),
            LocalNodeIdentity::default()
        );
        let relay =
            read_local_node_identity(&dir, "relay.example.com:19875", "relay.example.com:19875")
                .unwrap();
        assert_eq!(relay.node_id.as_deref(), Some("relay-id"));
        assert!(relay.enrolled);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn identity_keys_collapse_every_address_of_one_gateway() {
        const GW_ID: &str = "293471cd-37e3-41bd-b8c9-73305eb8dde3";
        let relay = identity_keys(Some(GW_ID), 19875, "https://gw.relay.example.com").unwrap();
        let lan = identity_keys(Some(GW_ID), 19875, "http://192.168.3.67:19876").unwrap();
        let local = identity_keys(Some(GW_ID), 19875, "http://localhost:19876").unwrap();
        // One Gateway = one id key, whichever address reached it.
        assert_eq!(relay.0, format!("gw:{GW_ID}"));
        assert_eq!(relay.0, lan.0);
        assert_eq!(relay.0, local.0);
        // The address keys still differ — they are only the legacy fallback.
        assert_ne!(relay.1, lan.1);

        // A Gateway with no id (pre-ADR-136) keys by the canonical address,
        // loopback spellings folded.
        let local = identity_keys(Some(""), 19875, "http://localhost:19876").unwrap();
        let loopback = identity_keys(None, 19875, "http://127.0.0.1:19876").unwrap();
        assert_eq!(local.0, "127.0.0.1:19875");
        assert_eq!(local.0, loopback.0);
    }

    fn enrolled_identity() -> LocalNodeIdentity {
        LocalNodeIdentity {
            node_id: Some("abc-123".to_string()),
            enrolled: true,
            node_token: Some("tok".to_string()),
        }
    }

    #[test]
    fn probe_classification_is_conservative_when_identity_is_unproven() {
        use reqwest::StatusCode;
        let enrolled = enrolled_identity();
        let pending = LocalNodeIdentity {
            node_id: Some("abc-123".to_string()),
            enrolled: false,
            node_token: None,
        };
        let empty = LocalNodeIdentity::default();
        // Rejected credential → another identity owns the port.
        assert_eq!(
            classify_node_info(StatusCode::FORBIDDEN, &enrolled, None),
            LocalNodeProbe::Foreign
        );
        // Anonymous probe while our own bucket may be mid-enrollment → unknown.
        assert_eq!(
            classify_node_info(StatusCode::FORBIDDEN, &pending, None),
            LocalNodeProbe::Unknown
        );
        // No bucket at all → whatever listens on the port is foreign.
        assert_eq!(
            classify_node_info(StatusCode::FORBIDDEN, &empty, None),
            LocalNodeProbe::Foreign
        );
        // A pre-/node/info node binary answers 404; never kill on that.
        assert_eq!(
            classify_node_info(StatusCode::NOT_FOUND, &enrolled, None),
            LocalNodeProbe::Unknown
        );
        // 200 without a readable body is not proof of anything.
        assert_eq!(
            classify_node_info(StatusCode::OK, &enrolled, None),
            LocalNodeProbe::Unknown
        );
    }

    #[test]
    fn probe_classification_matches_live_identity_not_address() {
        use reqwest::StatusCode;
        let enrolled = enrolled_identity();
        let matching = serde_json::json!({
            "node_id": "abc-123",
            "node_name": "box",
            "gateway_addr": "127.0.0.1:19875"
        });
        assert_eq!(
            classify_node_info(StatusCode::OK, &enrolled, Some(&matching)),
            LocalNodeProbe::Current
        );
        // Same node, another address reported: still ours (ADR-136 — the
        // bucket is the Gateway's id, and the address it dialled is history).
        let other_address = serde_json::json!({
            "node_id": "abc-123",
            "node_name": "box",
            "gateway_addr": "relay.example.com:19875"
        });
        assert_eq!(
            classify_node_info(StatusCode::OK, &enrolled, Some(&other_address)),
            LocalNodeProbe::Current
        );
        let other_node = serde_json::json!({
            "node_id": "other-id",
            "node_name": "box",
            "gateway_addr": "127.0.0.1:19875"
        });
        assert_eq!(
            classify_node_info(StatusCode::OK, &enrolled, Some(&other_node)),
            LocalNodeProbe::Foreign
        );
    }

    #[test]
    fn identity_read_prefers_the_gateway_id_bucket_over_the_legacy_address() {
        let dir = scratch_dir("idbucket");
        std::fs::write(
            dir.join("identity.json"),
            br#"{
                "version": 2,
                "identities": {
                    "gw:293471cd-37e3-41bd-b8c9-73305eb8dde3": {
                        "node_id": "id-keyed", "node_name": "box", "node_token": "tok",
                        "gateway_addr": "192.168.3.67:19875",
                        "gateway_id": "293471cd-37e3-41bd-b8c9-73305eb8dde3"
                    },
                    "127.0.0.1:19875": {
                        "node_id": "legacy", "node_name": "box",
                        "gateway_addr": "127.0.0.1:19875"
                    }
                }
            }"#,
        )
        .unwrap();
        let id_key = "gw:293471cd-37e3-41bd-b8c9-73305eb8dde3";
        let identity = read_local_node_identity(&dir, id_key, "192.168.3.67:19875").unwrap();
        assert_eq!(identity.node_id.as_deref(), Some("id-keyed"));
        // A pre-id machine that has not been adopted yet still reports the
        // legacy address bucket, so the Desktop never spawns a second node.
        let legacy = read_local_node_identity(&dir, "gw:other-id", "127.0.0.1:19875").unwrap();
        assert_eq!(legacy.node_id.as_deref(), Some("legacy"));
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod node_tunnel_url_tests {
    use super::tunnel_url_for;
    use reqwest::Url;

    /// The builder only maps a Gateway base URL onto the `/node-tunnel` URL —
    /// `https` → `wss`, `http` → `ws`, port kept. Whether the Node uses it is
    /// the Gateway's `/api/status.remote_origin` verdict, not this function's.
    #[test]
    fn relay_and_remote_hosts_use_wss_tunnel() {
        let relay =
            Url::parse("https://293471cd-37e3-41bd-b8c9-73305eb8dde3.relay.acowork.cn").unwrap();
        assert_eq!(
            tunnel_url_for(&relay).as_deref(),
            Some("wss://293471cd-37e3-41bd-b8c9-73305eb8dde3.relay.acowork.cn/node-tunnel")
        );

        let lan_http = Url::parse("http://192.168.1.20:19876").unwrap();
        assert_eq!(
            tunnel_url_for(&lan_http).as_deref(),
            Some("ws://192.168.1.20:19876/node-tunnel")
        );
    }
}

#[cfg(test)]
mod node_gateway_payload_tests {
    use super::node_gateway_payload;
    use reqwest::Url;

    /// ADR-136: the same Gateway at another address is handed to the running
    /// node over `PATCH /node/gateway`. A LAN address stays direct (no
    /// tunnel), a relay-reached one carries the `/node-tunnel` URL — the same
    /// rule the spawn path uses, so a re-point and a fresh spawn agree.
    #[test]
    fn a_lan_address_goes_direct_and_a_relay_address_carries_the_tunnel() {
        let lan = Url::parse("http://192.168.3.67:19876").unwrap();
        let payload = node_gateway_payload(&lan, 19875, false);
        assert_eq!(payload["gateway"], "192.168.3.67:19875");
        assert!(payload["gateway_tunnel"].is_null());
        // The address is the Gateway's HTTP base, so its port is the fact the
        // node does not have to guess.
        assert_eq!(payload["gateway_http_port"], 19876);

        let relay =
            Url::parse("https://293471cd-37e3-41bd-b8c9-73305eb8dde3.relay.acowork.cn").unwrap();
        let payload = node_gateway_payload(&relay, 19875, true);
        assert_eq!(
            payload["gateway"],
            "293471cd-37e3-41bd-b8c9-73305eb8dde3.relay.acowork.cn:19875"
        );
        assert_eq!(
            payload["gateway_tunnel"],
            "wss://293471cd-37e3-41bd-b8c9-73305eb8dde3.relay.acowork.cn/node-tunnel"
        );
        // Under the tunnel the HTTP path is the tunnel's, never a direct port.
        assert!(payload["gateway_http_port"].is_null());
    }
}

#[cfg(test)]
mod gateway_switch_tests {
    use super::is_gateway_switch;

    const LOOPBACK: &str = "http://127.0.0.1:19876";
    const LAN: &str = "http://192.168.3.67:19876";

    /// Cold start: nothing recorded yet, so the id comparison has no previous
    /// side — reading that as a switch killed the healthy local node on every
    /// Desktop launch.
    #[test]
    fn the_first_push_never_stops_the_local_node() {
        assert!(!is_gateway_switch(None, LOOPBACK, None, Some("gw-a")));
        assert!(!is_gateway_switch(None, LOOPBACK, None, None));
    }

    #[test]
    fn a_repeated_address_is_not_a_switch() {
        assert!(!is_gateway_switch(
            Some(LOOPBACK),
            LOOPBACK,
            Some("gw-a"),
            Some("gw-a")
        ));
    }

    /// ADR-136: one Gateway, three ways in — its node stays.
    #[test]
    fn the_same_gateway_at_a_new_address_is_not_a_switch() {
        assert!(!is_gateway_switch(
            Some(LOOPBACK),
            LAN,
            Some("gw-a"),
            Some("gw-a")
        ));
    }

    #[test]
    fn a_different_or_unidentified_gateway_is_a_switch() {
        assert!(is_gateway_switch(
            Some(LOOPBACK),
            LAN,
            Some("gw-a"),
            Some("gw-b")
        ));
        assert!(is_gateway_switch(Some(LOOPBACK), LAN, Some("gw-a"), None));
        assert!(is_gateway_switch(Some(LOOPBACK), LAN, None, Some("gw-b")));
    }
}
