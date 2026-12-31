//! Health and SSE event contracts for Gateway-managed subprocesses.
//!
//! Every Gateway-managed subprocess (embed, LSP relay, etc.) MUST expose
//! `GET /health` and `GET /events` (SSE) endpoints conforming to these
//! contracts. The Gateway supervisor uses `/health` for bootstrap and
//! `/events` for ongoing liveness monitoring.
//!
//! # `/health` endpoint
//!
//! Returns a [`HealthResponse`] JSON body. The `status` field uses one of:
//! - `"ok"` — process is healthy and serving requests
//! - `"degraded"` — process is running but with reduced functionality
//! - `"starting"` — process is still initializing
//!
//! # `/events` endpoint (SSE)
//!
//! Streams [`BusEvent`]s as SSE frames. Event names are defined in
//! [`sse_event`]. The supervisor watches for `heartbeat` events (2s cadence)
//! and treats a 10s gap as a stuck process.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Standard health check response that every Gateway-managed subprocess
/// MUST return from `GET /health`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    /// "ok" | "degraded" | "starting"
    pub status: String,
    /// Process version (from CARGO_PKG_VERSION)
    pub version: String,
    /// Process name for diagnostics (e.g. "acowork-embed", "acowork-lsp-relay")
    pub process: String,
    /// Process-specific payload (model info for embed, language count for LSP relay)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
    /// Which source commit this process was built from —
    /// [`crate::BUILD_STAMP`]. Diagnostic only: nothing in the product branch
    /// on it (mixed builds are a legal deployment state), but an e2e harness
    /// that just booted a process tree needs to know that every binary in it
    /// came from the commit under test — a stale sibling answering 404 is the
    /// failure this field exists to name.
    #[serde(default)]
    pub build_stamp: String,
}

/// Standard SSE event names used by the supervisor.
pub mod sse_event {
    /// Periodic liveness signal (2s cadence).
    pub const HEARTBEAT: &str = "heartbeat";
    /// Application-level state transition.
    pub const STATE: &str = "state";
}

/// Recommended constants for supervisor configuration.
pub mod supervisor_defaults {
    use super::Duration;

    /// Heartbeat cadence from the subprocess (ms).
    pub const HEARTBEAT_INTERVAL_MS: u64 = 2000;
    /// Max gap between heartbeats before the supervisor considers the process stuck.
    pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(10);
    /// Grace period after spawn before connection failures count as restart triggers.
    pub const STARTUP_GRACE: Duration = Duration::from_secs(10);
    /// Poll interval during startup grace.
    pub const STARTUP_POLL: Duration = Duration::from_secs(2);

    /// Environment variable that overrides [`STARTUP_GRACE`], in whole seconds.
    pub const STARTUP_GRACE_ENV: &str = "ACOWORK_STARTUP_GRACE_SECS";

    /// The startup grace this process actually uses.
    ///
    /// [`STARTUP_GRACE`] is sized for a laptop where the box is idle and a
    /// managed service needs a couple of seconds to migrate its database and
    /// write its port file. It is *not* sized for a loaded machine: on a
    /// 4-vCPU CI runner running several Gateway e2e suites at once, `acowork-user`
    /// routinely needs more than 10s, and the supervisor kills it mid-boot,
    /// restarts it, and the restarts queue up behind each other — a restart
    /// storm that no amount of patience on the *caller* side can outwait.
    ///
    /// Only the readiness budget is overridable, and only through the
    /// environment, so production behaviour stays pinned to the constant:
    /// e2e harnesses export `ACOWORK_STARTUP_GRACE_SECS` on the Gateway they
    /// spawn, and nothing else sets it.
    pub fn startup_grace() -> Duration {
        use std::sync::OnceLock;
        static GRACE: OnceLock<Duration> = OnceLock::new();
        *GRACE.get_or_init(|| {
            std::env::var(STARTUP_GRACE_ENV)
                .ok()
                .and_then(|raw| raw.trim().parse::<u64>().ok())
                .filter(|secs| *secs > 0)
                .map(Duration::from_secs)
                .unwrap_or(STARTUP_GRACE)
        })
    }
    /// Minimum backoff between restart attempts.
    pub const RESTART_BACKOFF_MIN: Duration = Duration::from_secs(1);
    /// Maximum backoff between restart attempts.
    pub const RESTART_BACKOFF_MAX: Duration = Duration::from_secs(60);
    /// Sliding window for counting restart attempts.
    pub const RESTART_WINDOW: Duration = Duration::from_secs(5 * 60);
    /// Give up after this many restarts within `RESTART_WINDOW`.
    pub const MAX_RESTART_ATTEMPTS: u32 = 5;
    /// Max time an alive-but-unresponsive embed is tolerated before the
    /// supervisor force-kills and restarts it. A zombie PID keeps the
    /// "process alive" check true forever, so without this cap the
    /// supervisor would wait indefinitely instead of self-healing.
    pub const EMBED_STALE_TIMEOUT: Duration = Duration::from_secs(30);
}
