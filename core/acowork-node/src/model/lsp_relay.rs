//! LSP relay sidecar data model (ADR-055 §6.7 / ADR-089).
//!
//! Pure facts about the relay process and its default port. The
//! supervisor that spawns/health-checks it stays in `sidecar/`.

/// Default port for the LSP Relay service.
pub const LSP_RELAY_DEFAULT_PORT: u16 = 19878;

/// State of the LSP Relay process.
#[derive(Debug, Clone)]
pub struct LspRelayProcessState {
    /// PID of the running acowork-lsp-relay process.
    /// Zero means an already-running external LSP Relay.
    pub pid: u32,
    /// Port the LSP Relay is listening on.
    pub port: u16,
    /// Whether the process has completed startup and health check.
    pub ready: bool,
}

/// Health check result from acowork-lsp-relay.
#[derive(Debug, Clone)]
pub struct LspRelayHealthStatus {
    pub ready: bool,
    /// Number of configured languages (from /health details).
    pub language_count: Option<usize>,
}

/// The relay has no hot reload (`OnceLock`, one config read per process), so
/// propagating a server-list change costs a restart — which drops the
/// editors' LSP Websockets. That is why this is a message to the supervisor
/// rather than something the write handler does inline: the supervisor
/// coalesces a burst into one restart and owns the kill/respawn pairing.
#[derive(Debug, Clone)]
pub struct LspRelayRestartRequest {
    /// What asked for it, for the log line only.
    pub reason: &'static str,
}
