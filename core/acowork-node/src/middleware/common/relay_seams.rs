//! Seams to the LSP relay sidecar (ADR-091 §5.6/§5.8).
//!
//! A capability that changes the server list must be able to say "restart
//! the relay" and "probe again" without owning a process, a channel or an
//! HTTP client. The concrete handles are wired at the adapter edge, where
//! the supervisor's channel and the relay endpoint are known.

/// Ask the relay supervisor to restart the relay.
pub trait RelayRestart: Send + Sync {
    /// Whether the request was accepted. A closed channel means no
    /// supervisor is listening, and the caller must not promise a restart
    /// it will not get.
    fn request(&self, reason: &'static str) -> bool;
}

/// Start a background convergence pass against the relay's probe API.
pub trait ConvergeTrigger: Send + Sync {
    /// `forced` bypasses the relay's own status TTL (and refreshes its
    /// profile PATH), which is how a freshly installed binary becomes
    /// visible without a restart (§5.10).
    fn spawn(&self, forced: bool, reason: &'static str);
}
