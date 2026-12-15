//! In-process "something changed, go look" signal between a tool and the loop.
//!
//! Two tools need to tell the Runtime's main loop that they have changed a file
//! the loop is responsible for announcing to the outside world:
//!
//! - [`crate::middleware::domain::tools::mcp::mcp_notify::McpConfigNotifier`] — "reconnect the MCP servers"
//!   (`agent_mcp.json` changed);
//! - [`crate::middleware::domain::dispatch::instance_change::InstanceChangeNotifier`] — "re-publish the
//!   retained config snapshot" (`self_evolve` wrote instance state).
//!
//! They are two consequences of the *same* mechanism, so the mechanism lives
//! here once and each notifier is a named newtype over it. The names stay
//! separate on purpose: they mean different things to the subscriber, and one
//! must never be silently wired to the other's branch ([`crate::middleware::domain::dispatch::instance_change`]
//! §"Why not reuse `mcp_notify`").
//!
//! # Semantics
//!
//! `tokio::sync::watch<()>`: concurrent sends are coalesced — one `changed()`
//! answers "something moved", which is all a "re-read the file" subscriber
//! needs — and [`Signal::notify`] is idempotent. A dropped duplicate is
//! correct, because the subscriber re-reads the authoritative file rather than
//! consuming a payload.

use std::sync::Arc;
use tokio::sync::watch;

/// Shared "go look again" bell: clone the `Arc` to share it between a tool and
/// the main loop, pass a [`watch::Receiver`] into the loop's `select!`.
#[derive(Clone)]
pub struct Signal {
    tx: watch::Sender<()>,
}

impl Signal {
    /// Create a signal and the receiver its owner should hold.
    pub fn new() -> (Self, watch::Receiver<()>) {
        let (tx, rx) = watch::channel(());
        (Self { tx }, rx)
    }

    /// Ring the bell.
    ///
    /// Idempotent — a receiver that has not consumed the previous signal just
    /// sees the newer one (watch semantics).
    pub fn notify(&self) {
        self.tx.send_modify(|v| *v = ());
    }

    /// A new receiver. The Runtime takes one for its main loop; a test takes
    /// its own and never steals the loop's.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.tx.subscribe()
    }

    /// Number of live receivers — surfaced through the owning notifier's
    /// `Debug` so "nobody is listening" is visible in a log.
    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
    }
}

impl std::fmt::Debug for Signal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Signal")
            .field("receiver_count", &self.receiver_count())
            .finish()
    }
}

impl Default for Signal {
    fn default() -> Self {
        // The owner's receiver is not needed here: `subscribe()` hands out as
        // many as a caller wants, and dropping the initial one cannot disable
        // the channel.
        let (this, _rx) = Self::new();
        this
    }
}

/// Type-erased shared reference, for injection into tool construction.
pub type SignalRef = Option<Arc<Signal>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notify_rings_every_subscriber() {
        let (signal, mut owner_rx) = Signal::new();
        let mut test_rx = signal.subscribe();
        let _ = owner_rx.borrow_and_update();
        let _ = test_rx.borrow_and_update();
        assert!(!owner_rx.has_changed().unwrap_or(false));

        signal.notify();
        assert!(owner_rx.has_changed().unwrap_or(false));
        assert!(test_rx.has_changed().unwrap_or(false));
    }

    #[test]
    fn notifies_are_idempotent_and_coalesced() {
        let (signal, mut rx) = Signal::new();
        let _ = rx.borrow_and_update();

        // Five writes in one turn are one "re-read the file" for the loop.
        for _ in 0..5 {
            signal.notify();
        }
        assert!(rx.has_changed().unwrap_or(false));
        let _ = rx.borrow_and_update();
        assert!(!rx.has_changed().unwrap_or(false));
    }

    #[test]
    fn default_creates_a_usable_signal() {
        let signal = Signal::default();
        let rx = signal.subscribe();
        signal.notify();
        assert!(rx.has_changed().unwrap_or(false));
        assert_eq!(signal.receiver_count(), 1);
    }
}