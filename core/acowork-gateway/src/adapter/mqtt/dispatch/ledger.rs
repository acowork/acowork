//! Node boot ledger and retained-replay guard (ADR-059 §7.2).

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

/// Window within which an offline signal (LWT `offline` status or an
/// empty retained `NodeReady`) is treated as a stale retained replay
/// rather than a live event (ADR-059 §7.2 replay race).
///
/// When the Gateway MQTT client (re)connects, the broker replays its
/// retained snapshot asynchronously; the replayed queue can deliver a
/// pre-reconnect offline snapshot AFTER the node's live re-announcement
/// (`status=online` + `NodeReady`) already marked it ready. Without the
/// guard such a stale snapshot demotes a healthy node back to BOOTING
/// with no recovery path (its control gate keeps rejecting the node's
/// work; the Runtime's LLM availability can get stuck in LOADING).
/// Retained replay of the small node
/// topic set completes in well under this bound, so any offline signal
/// arriving within it of a gateway (re)connect + node re-announcement
/// is a replay.
const REPLAY_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

/// Nodes for which we have already emitted an INFO "control plane ready".
/// MQTT flaps demote→ready repeatedly; INFO only once per process lifetime
/// keeps the rolling log readable while DEBUG still sees every edge.
pub(super) fn node_ready_info_once(node_id: &str) -> bool {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let set = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    set.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(node_id.to_string())
}

/// Per-node boot generations and the autostart claims against them.
///
/// A node re-publishes its retained `NodeReady` every 5 s as a presence
/// heartbeat (`PRESENCE_REASSERT_INTERVAL`) — it is NOT a boot signal, and
/// treating it as one is what made autostart re-run its whole pass every
/// five seconds forever (2026-12-02 storm). Boot-scoped work is therefore
/// keyed on a *generation*, and this is the ledger of which generations
/// have already been served.
///
/// # Where the generation comes from
///
/// The node owns it: `NodeReady.boot_epoch` is a persisted per-daemon-start
/// counter, so "this is a boot I have not applied yet" is stated by the
/// party that knows rather than inferred by the party that watches
/// (ADR-059 §7.2.1).
///
/// [`Self::note_offline_edge`] is the fallback for a node too old to report
/// an epoch (`boot_epoch == 0`, the proto default). It infers the same edge
/// from having observed the node offline first, which is strictly weaker: a
/// crash-and-fast-restart whose `offline` LWT lands inside
/// [`REPLAY_WINDOW`] is classified as a retained replay and never bumps the
/// counter — the new boot's `NodeReady` then reads as a heartbeat and that
/// boot's autostart pass never runs. Hence the wire field.
///
/// # Why an object and not statics
///
/// It is state, and it used to be two process-global `OnceLock`s that
/// disagreed with each other (the bump wrote into a map nothing read, so
/// after a node's first boot autostart never ran again — silently, because
/// the read path looked healthy). Globals also make the state unnameable to
/// a test: two tests anywhere in the binary share one map, so isolation
/// depends on choosing unique node ids by hand. Owning it in
/// [`DispatchContext`] makes each instance real state with a lifetime, and
/// lets a test construct exactly the history it wants.
#[derive(Debug, Default)]
pub struct NodeBootLedger {
    /// Boot rounds inferred from observed offline edges (legacy nodes).
    inferred: Mutex<HashMap<String, u64>>,
    /// The generation whose autostart pass has already been claimed.
    applied: Mutex<HashMap<String, u64>>,
}

impl NodeBootLedger {
    /// This node's inferred generation (bumped only by
    /// [`Self::note_offline_edge`]).
    fn inferred_generation(&self, node_id: &str) -> u64 {
        let mut guard = self.inferred.lock().unwrap_or_else(|e| e.into_inner());
        *guard.entry(node_id.to_string()).or_insert(0)
    }

    /// Record that the node was observed offline: its next `NodeReady` is a
    /// fresh boot rather than a presence re-assert.
    pub fn note_offline_edge(&self, node_id: &str) {
        let mut guard = self.inferred.lock().unwrap_or_else(|e| e.into_inner());
        *guard.entry(node_id.to_string()).or_insert(0) += 1;
    }

    /// The generation to key boot-scoped work on: the node's own epoch when
    /// it reports one, the inferred offline edge otherwise.
    ///
    /// The two live in separate value ranges, so a node that starts
    /// reporting an epoch mid-life cannot alias a generation previously
    /// inferred for it: epochs are offset above `u32::MAX`, a bound the
    /// inferred counter (observed edges per Gateway process lifetime) never
    /// reaches.
    pub fn generation(&self, node_id: &str, boot_epoch: u32) -> u64 {
        match boot_epoch {
            0 => self.inferred_generation(node_id),
            epoch => u64::from(u32::MAX) + u64::from(epoch),
        }
    }

    /// Whether this `(node, boot generation)` still owes an autostart pass.
    ///
    /// Claims the generation, so N concurrent/duplicated `NodeReady`
    /// messages for the same boot run exactly one pass. A duplicate pass
    /// would be harmless (the node applies the set against its own table),
    /// but it would be a control round-trip per message, and "the trigger is
    /// an edge" is worth keeping true at the source.
    pub fn claim_autostart_pass(&self, node_id: &str, boot_epoch: u32) -> bool {
        let generation = self.generation(node_id, boot_epoch);
        let mut guard = self.applied.lock().unwrap_or_else(|e| e.into_inner());
        match guard.get(node_id) {
            Some(done) if *done == generation => false,
            _ => {
                guard.insert(node_id.to_string(), generation);
                true
            }
        }
    }
}

/// Historical ADR-055 §6.13.3 window. Disconnect no longer deletes a
/// node's agents or the shared ownership table. A phone that cannot
/// reach the broker used to arm this timer, the timer published empty
/// retained topics, and the next Gateway start replayed those
/// tombstones as uninstall — including for the PC node when that node
/// had flapped in the same incident. Presence may go offline. Inventory
/// and `agent_owners.json` stay until an explicit per-agent uninstall.
pub const NODE_OFFLINE_REMOVAL_GRACE: std::time::Duration = std::time::Duration::from_secs(120);

/// Per-node last-live-online-signal bookkeeping for the replay guard.
///
/// An offline signal is only treated as a stale replay when BOTH hold:
/// - the Gateway MQTT client (re)connected within [`REPLAY_WINDOW`]
///   (retained replays only exist right after a (re)subscribe), and
/// - the node announced a live online signal AFTER that reconnect
///   (the node re-announced, so an offline snapshot predating the
///   reconnect is stale).
///
/// Synchronous (called from the dispatch path) — the timestamps must
/// be visible to the demote checks in the same message-processing order
/// the broker delivered the live signals, which is what makes the
/// suppression deterministic.
#[derive(Default)]
pub struct NodeReplayGuard {
    last_online_signal: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    last_gateway_reconnect: std::sync::Mutex<Option<std::time::Instant>>,
}

impl NodeReplayGuard {
    /// Record a live online signal for `node_id` (`status=online` or a
    /// non-empty `NodeReady`).
    pub fn mark_online(&self, node_id: &str) {
        self.last_online_signal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(node_id.to_string(), std::time::Instant::now());
    }

    /// Record a Gateway MQTT client (re)connection (ConnAck).
    ///
    /// Called by the Gateway's own MQTT poll task; retained replays
    /// only exist in the window following a (re)subscribe.
    pub fn mark_gateway_reconnect(&self) {
        *self
            .last_gateway_reconnect
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    }

    /// Whether an offline signal for `node_id` is a stale replay.
    ///
    /// True only when the Gateway recently (re)connected AND the node
    /// announced a live online signal after that reconnect — i.e. the
    /// node already re-announced, so a queued offline snapshot
    /// predating the reconnect must be ignored. A genuine offline (no
    /// recent gateway reconnect, or a node that never re-announced) is
    /// never suppressed.
    pub fn is_replay(&self, node_id: &str) -> bool {
        let reconnect = self
            .last_gateway_reconnect
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(gw_reconnect) = *reconnect else {
            return false;
        };
        if gw_reconnect.elapsed() >= REPLAY_WINDOW {
            return false;
        }
        let signals = self
            .last_online_signal
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        matches!(signals.get(node_id), Some(t) if *t > gw_reconnect)
    }

    /// Drop the per-node bookkeeping (the node left the fleet for
    /// good — ADR-055 §6.13.3). Keeps the map from growing with dead
    /// node ids and clears any stale suppression state.
    pub fn forget(&self, node_id: &str) {
        self.last_online_signal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(node_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_pass_is_claimed_once_per_node_boot_epoch() {
        let ledger = NodeBootLedger::default();
        assert!(
            ledger.claim_autostart_pass("n-1", 5),
            "first NodeReady of a boot owes a pass"
        );
        assert!(
            !ledger.claim_autostart_pass("n-1", 5),
            "presence re-assert of the same boot owes nothing"
        );
        assert!(!ledger.claim_autostart_pass("n-1", 5));
        assert!(
            ledger.claim_autostart_pass("n-1", 6),
            "a new boot owes its own pass"
        );
        assert!(!ledger.claim_autostart_pass("n-1", 6));
        // Per node, not per Gateway: another node's first boot is its own.
        assert!(ledger.claim_autostart_pass("n-2", 5));
    }
    #[test]
    fn node_without_boot_epoch_falls_back_to_the_offline_edge() {
        let ledger = NodeBootLedger::default();
        assert!(ledger.claim_autostart_pass("n-1", 0));
        assert!(!ledger.claim_autostart_pass("n-1", 0));
        ledger.note_offline_edge("n-1");
        assert!(
            ledger.claim_autostart_pass("n-1", 0),
            "an observed offline edge marks a new inferred boot"
        );
        assert!(!ledger.claim_autostart_pass("n-1", 0));
    }
    #[test]
    fn reported_epoch_cannot_alias_an_inferred_generation() {
        let ledger = NodeBootLedger::default();
        assert_eq!(ledger.generation("n-1", 0), 0);
        for _ in 0..3 {
            ledger.note_offline_edge("n-1");
        }
        assert_eq!(
            ledger.generation("n-1", 0),
            3,
            "inferred generations stay small"
        );
        assert_eq!(
            ledger.generation("n-1", 1),
            u64::from(u32::MAX) + 1,
            "epochs live above the inferred range"
        );
        assert!(
            ledger.claim_autostart_pass("n-1", 1),
            "a first epoch report on a node that had only inferred ones owes a pass"
        );
    }
}
