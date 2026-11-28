//! Instance-state change notifier — "this agent's writable layer changed".
//!
//! `self_evolve` writes the agent's own instance state (name, MCP servers,
//! skills) and then rings this bell. The main loop subscribes and answers in
//! the one place that can tell the outside world: it re-publishes the retained
//! `acowork/agents/{id}/config` snapshot, which is what the Desktop already
//! watches to know a per-agent view is stale (ADR-040 §7).
//!
//! # Why a channel instead of publishing from the tool
//!
//! The tool holds files and an agent home; it does not hold the MQTT client,
//! and giving it one would put a transport in a tool that is unit-tested on a
//! tempdir. The same reason `mcp_notify` exists for the reconnect: the tool
//! states a fact ("the config on disk changed"), and the runtime decides what
//! the fact costs. Keeping them separate is what lets the tool's tests run
//! without a broker.
//!
//! # Why not reuse `mcp_notify`
//!
//! Different consequence. `mcp_notify` means "reconnect the MCP servers" — an
//! install that also rang it would tear down and re-establish every connection
//! to announce a skill file. This one means "re-publish the snapshot": cheap,
//! and true for all five write actions (ADR-124 D2).
//!
//! # Semantics
//!
//! `tokio::sync::watch<()>`, exactly like `mcp_notify`: concurrent writes are
//! coalesced (one changed() answers "something moved", which is all the
//! subscriber needs), and `notify()` is idempotent. Losing a duplicate signal
//! is correct — the subscriber re-reads the file, so it always lands on the
//! latest state.

use std::sync::Arc;
use tokio::sync::watch;

/// Lightweight shared notifier for instance-state changes.
#[derive(Clone)]
pub struct InstanceChangeNotifier {
    tx: watch::Sender<()>,
}

impl InstanceChangeNotifier {
    /// Create a notifier and the receiver its owner should hold.
    pub fn new() -> (Self, watch::Receiver<()>) {
        let (tx, rx) = watch::channel(());
        (Self { tx }, rx)
    }

    /// Signal that the instance layer changed on disk.
    ///
    /// Idempotent — a receiver that has not consumed the previous signal just
    /// sees the newer one (watch semantics), which is the right answer for a
    /// "re-read the file" subscriber.
    pub fn notify(&self) {
        self.tx.send_modify(|v| *v = ());
    }

    /// A new receiver. The Runtime takes one for its main loop; a test takes
    /// its own and never steals the loop's.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.tx.subscribe()
    }
}

impl std::fmt::Debug for InstanceChangeNotifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceChangeNotifier")
            .field("receiver_count", &self.tx.receiver_count())
            .finish()
    }
}

impl Default for InstanceChangeNotifier {
    fn default() -> Self {
        let (this, _rx) = Self::new();
        this
    }
}

/// Type-erased shared reference, so tool construction takes one parameter
/// instead of one per consequence (mirrors [`crate::mcp_notify::McpNotifyRef`]).
///
/// `None` is a real mode, not a degraded one: a standalone/unit-test runtime
/// has nobody to tell, and the on-disk file stays authoritative.
pub type InstanceChangeRef = Option<Arc<InstanceChangeNotifier>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subscriber_sees_a_notify() {
        let (notifier, mut rx) = InstanceChangeNotifier::new();
        let _ = rx.borrow_and_update();
        assert!(!rx.has_changed().unwrap_or(false));

        notifier.notify();
        assert!(rx.has_changed().unwrap_or(false));
    }

    #[test]
    fn notify_is_idempotent_and_coalesced() {
        let (notifier, mut rx) = InstanceChangeNotifier::new();
        let _ = rx.borrow_and_update();

        // Five writes in one turn (the S5 budget allows 2, but the channel
        // must not depend on that) are one "re-read the file" for the loop.
        for _ in 0..5 {
            notifier.notify();
        }
        assert!(rx.has_changed().unwrap_or(false));
        let _ = rx.borrow_and_update();
        assert!(!rx.has_changed().unwrap_or(false));
    }

    #[test]
    fn every_subscriber_sees_the_same_signal() {
        let (notifier, mut loop_rx) = InstanceChangeNotifier::new();
        let mut test_rx = notifier.subscribe();
        let _ = loop_rx.borrow_and_update();
        let _ = test_rx.borrow_and_update();

        notifier.notify();
        assert!(loop_rx.has_changed().unwrap_or(false));
        assert!(test_rx.has_changed().unwrap_or(false));
    }

    #[test]
    fn default_creates_a_usable_notifier() {
        let notifier = InstanceChangeNotifier::default();
        let rx = notifier.subscribe();
        notifier.notify();
        assert!(rx.has_changed().unwrap_or(false));
    }
}