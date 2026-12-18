//! acowork-doc supervisor integration test (D0 exit).
//!
//! Verifies the D0-4 / D0 acceptance against the **real** `acowork-doc`
//! binary without booting a second Gateway:
//!   1. the supervisor spawns doc and writes `doc_process` with a reachable
//!      port (`GET /health` answers `process = acowork-doc`);
//!   2. after the process is killed, the supervisor auto-restarts it
//!      (exponential backoff) and `doc_process` is repopulated.
//!
//! Mirrors the pm-dev-plan lifecycle checks; the restart machinery itself is
//! shared `acowork-core::supervisor` (ADR-019), this test guards *our*
//! wiring (spawn args, port file, state write).

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "support/binary.rs"]
mod binary;

use acowork_gateway::gateway::state::GatewayState;
use acowork_gateway::lifecycle::doc_supervisor::{DocProcessState, DocSupervisorConfig};
use tokio::sync::RwLock;
use tokio::time::sleep;

/// Pick a free TCP port to reduce collision risk during parallel test runs.
fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

/// Locate the `acowork-doc` binary relative to the test executable.
fn doc_binary() -> PathBuf {
    binary::locate("acowork-doc")
}

/// Kill a process by OS pid (cross-platform test helper).
fn kill_pid(pid: u32) {
    let result = if cfg!(windows) {
        Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F", "/T"])
            .output()
    } else {
        Command::new("kill").arg("-9").arg(pid.to_string()).output()
    };
    let _ = result;
}

/// Poll `doc_process` until it becomes `Some` (or timeout).
async fn wait_doc_process(
    state: &Arc<RwLock<GatewayState>>,
    timeout: Duration,
) -> Option<DocProcessState> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(proc) = state.read().await.doc_process.clone() {
            return Some(proc);
        }
        if Instant::now() >= deadline {
            return None;
        }
        sleep(Duration::from_millis(100)).await;
    }
}

/// Poll `doc_process` until it holds a process with a **different** pid than
/// `previous` (i.e. the supervisor has respawned after a kill).
async fn wait_doc_process_pid(
    state: &Arc<RwLock<GatewayState>>,
    previous: u32,
    timeout: Duration,
) -> Option<DocProcessState> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(proc) = state.read().await.doc_process.clone()
            && proc.pid != previous
        {
            return Some(proc);
        }
        if Instant::now() >= deadline {
            return None;
        }
        sleep(Duration::from_millis(100)).await;
    }
}

/// Readiness budget for the in-process supervisor.
///
/// The shipping `STARTUP_GRACE` (10 s) is sized for an idle laptop; on a
/// loaded 4-vCPU CI runner a cold `acowork-doc` needs longer, and a doc killed
/// mid-boot is never written to `doc_process` — the test then only ever sees
/// "should be populated after startup grace". `support/proc.rs` widens the
/// same knob for Gateways it spawns; this suite's supervisor runs *in this
/// process*, so the variable must be set here — before the first read, which
/// is memoised in a `OnceLock`.
const TEST_GRACE_SECS: &str = "60";
const WAIT_BUDGET: Duration = Duration::from_secs(75);

fn widen_startup_grace() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if std::env::var_os("ACOWORK_STARTUP_GRACE_SECS").is_none() {
            // SAFETY: set once, before any supervisor in this test binary
            // starts; nothing else here reads the environment concurrently.
            unsafe { std::env::set_var("ACOWORK_STARTUP_GRACE_SECS", TEST_GRACE_SECS) };
        }
    });
}

/// `doc.log` in the supervisor's temp dir is the child's captured stderr — the
/// only record of why a doc that never reaches `/health` went down, so a
/// timeout message carries its tail with it. An *empty* file means the child
/// died before its first log line (or never spawned), which says nothing
/// about why — then re-run the same command by hand and report what it says.
fn doc_log_tail(tmp: &tempfile::TempDir) -> String {
    let path = tmp.path().join("logs").join("doc.log");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => return format!("\n(no doc.log at {}: {e})", path.display()),
    };
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(30);
    let mut out = format!(
        "\n--- {} ({} bytes) ---\n{}",
        path.display(),
        text.len(),
        lines[from..].join("\n")
    );
    if text.is_empty() {
        out.push_str(&probe_doc_spawn(tmp));
    }
    out
}

/// Run the supervisor's doc command directly and report what happens — a
/// 20 s version of the child with its stderr in hand.
fn probe_doc_spawn(tmp: &tempfile::TempDir) -> String {
    let port = free_port();
    let port_file = tmp.path().join("probe.port");
    let err_path = tmp.path().join("probe.stderr");
    let err_file = std::fs::File::create(&err_path).expect("probe stderr file");
    let mut child = match Command::new(doc_binary())
        .args(["--host", "127.0.0.1"])
        .arg("--port")
        .arg(port.to_string())
        .arg("--port-file")
        .arg(&port_file)
        .args(["--gateway-health-url", "http://127.0.0.1:9/health"])
        .args(["--log-level", "info"])
        .args(["--mqtt-host", "127.0.0.1", "--mqtt-port", "19875"])
        .arg("--data-dir")
        .arg(tmp.path().join("probe-data"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::from(err_file))
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return format!("\nprobe: spawn of {:?} failed: {e}", doc_binary()),
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut ready = false;
    let mut exit = None;
    while Instant::now() < deadline {
        if port_file.exists() {
            ready = true;
            break;
        }
        if let Ok(Some(status)) = child.try_wait() {
            exit = Some(status);
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    let err = std::fs::read_to_string(&err_path).unwrap_or_default();
    let lines: Vec<&str> = err.lines().collect();
    let from = lines.len().saturating_sub(20);
    format!(
        "\nprobe: ready={ready} exit={exit:?} stderr({} bytes)={}\n{}",
        err.len(),
        err_path.display(),
        lines[from..].join("\n")
    )
}

/// Start the doc supervisor on a fresh temp dir; returns state handle + cfg.
fn start_supervisor(port: u16) -> (Arc<RwLock<GatewayState>>, tempfile::TempDir) {
    widen_startup_grace();
    let tmp = tempfile::TempDir::new().expect("temp dir");
    let state = Arc::new(RwLock::new(GatewayState::new(
        &tmp.path().join("vault").to_string_lossy(),
    )));
    let cfg = DocSupervisorConfig {
        doc_bin: doc_binary(),
        port,
        port_file: tmp.path().join("doc.port"),
        log_dir: tmp.path().join("logs"),
        gateway_health_url: "http://127.0.0.1:9/health".to_string(), // unreachable → watchdog idle
        data_dir: Some(tmp.path().join("data")),
        request_ttl_hours: None,
        mqtt_port: 19875,
        mqtt_password: None,
        // Plan §7 G5: standalone test supervisor has no Gateway to push
        // receipts to — same shape as the pre-G5 process.
        gateway_url: None,
        gateway_token: None,
    };
    acowork_gateway::lifecycle::doc_supervisor::start_doc_supervisor(cfg, state.clone());
    (state, tmp)
}

/// Supervisor spawns doc, writes `doc_process`, and `/health` answers with
/// the doc identity on the reported port.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervisor_spawns_doc_and_reports_port() {
    let port = free_port();
    let (state, tmp) = start_supervisor(port);

    let proc = wait_doc_process(&state, WAIT_BUDGET)
        .await
        .unwrap_or_else(|| panic!("doc_process not ready in time{}", doc_log_tail(&tmp)));
    assert!(proc.ready, "doc_process should be ready");
    assert_eq!(proc.port, port, "doc should bind the requested free port");

    let resp = reqwest::get(format!("http://127.0.0.1:{}/health", port))
        .await
        .expect("GET doc /health");
    assert_eq!(resp.status(), 200, "doc /health should return 200");
    let body: serde_json::Value = resp.json().await.expect("health body is JSON");
    assert_eq!(body["process"], "acowork-doc");
}

/// Killing the doc process triggers the supervisor's auto-restart; the new
/// process reports a (possibly different) port and stays healthy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervisor_restarts_doc_after_kill() {
    let port = free_port();
    let (state, tmp) = start_supervisor(port);

    let first = wait_doc_process(&state, WAIT_BUDGET)
        .await
        .unwrap_or_else(|| panic!("doc_process not ready in time{}", doc_log_tail(&tmp)));
    assert!(first.ready);
    assert!(reqwest::get(format!("http://127.0.0.1:{}/health", first.port))
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false));

    // Kill the process — the supervisor must detect exit and respawn.
    kill_pid(first.pid);

    // Wait for the supervisor to clear the old entry and repopulate with a
    // genuinely *new* process (the old Some may linger a moment after kill).
    let second = wait_doc_process_pid(&state, first.pid, WAIT_BUDGET)
        .await
        .unwrap_or_else(|| panic!("doc_process never respawned{}", doc_log_tail(&tmp)));
    // Allow the restart to bind a fresh port (the old port may be in
    // TIME_WAIT), so only require readiness + reachable health.
    assert!(second.ready, "restarted doc should be ready");
    assert!(
        reqwest::get(format!("http://127.0.0.1:{}/health", second.port))
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false),
        "restarted doc /health should answer on its reported port"
    );
}
