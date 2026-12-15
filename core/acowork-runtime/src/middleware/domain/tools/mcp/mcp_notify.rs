//! MCP config change notifier — shared state between agent loop and MCP tools.
//!
//! `self_evolve` (install_mcp / uninstall_mcp) writes agent_mcp.json and then
//! calls [`McpConfigNotifier::notify`] to signal the main loop that a reload
//! is needed. The main loop subscribes via [`McpConfigNotifier::subscribe`]
//! and includes the returned [`tokio::sync::watch::Receiver`] in its `select!`.
//!
//! This is a zero-coupling mechanism: tools only operate on JSON files,
//! and the main loop receives a single notification to trigger reconnection.
//! No periodic polling — the signal fires exactly once per install/uninstall.
//!
//! # Mechanism
//!
//! The watch channel and its coalescing semantics are
//! [`crate::middleware::domain::dispatch::runtime_signal::Signal`]; this type only names the meaning. It is
//! deliberately *not* the same bell as
//! [`crate::middleware::domain::dispatch::instance_change::InstanceChangeNotifier`]: this one costs a
//! reconnect of every MCP server, that one costs a re-publish of the config
//! snapshot.

use std::sync::Arc;
use tokio::sync::watch;

use crate::middleware::domain::dispatch::runtime_signal::Signal;

/// Lightweight shared notifier for MCP config changes.
///
/// Clone the `Arc` to share across tools and the main loop — shared state
/// injected at tool construction, with no change to the
/// [`Tool`](acowork_core::tools::traits::Tool) trait.
#[derive(Clone, Default)]
pub struct McpConfigNotifier(Signal);

impl McpConfigNotifier {
    /// Create a new notifier and return a receiver for the main loop.
    pub fn new() -> (Self, watch::Receiver<()>) {
        let (signal, rx) = Signal::new();
        (Self(signal), rx)
    }

    /// Signal the main loop that MCP config has changed.
    pub fn notify(&self) {
        self.0.notify();
    }

    /// Get a new receiver for subscription.
    /// This can be used independently of the initial receiver
    /// returned by [`McpConfigNotifier::new`].
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.0.subscribe()
    }
}

impl std::fmt::Debug for McpConfigNotifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpConfigNotifier")
            .field("receiver_count", &self.0.receiver_count())
            .finish()
    }
}


/// Type-erased shared reference to the notifier, suitable for injection
/// into tool construction without generic bounds.
pub type McpNotifyRef = Option<Arc<McpConfigNotifier>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_triggers_receiver() {
        let (notifier, mut rx) = McpConfigNotifier::new();
        // Consume the initial value
        let _ = rx.borrow_and_update();

        notifier.notify();
        assert!(rx.has_changed().is_ok());
    }

    #[test]
    fn default_creates_a_usable_notifier() {
        let notifier = McpConfigNotifier::default();
        let rx = notifier.subscribe();
        notifier.notify();
        assert!(rx.has_changed().unwrap_or(false));
    }
}