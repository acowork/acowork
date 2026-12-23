//! Tunnel counters (ADR-134 §7 P3).
//!
//! The Gateway has no metrics registry (no `metrics` crate anywhere in its
//! dependency graph), so observability for the tunnel is what the code can
//! honestly provide: **atomic counters on the session and on the registry**,
//! surfaced two ways — a structured log line when a session closes, and a
//! snapshot any caller can read (`NodeTunnelRegistry::totals`).
//!
//! Every counter is monotonic; nothing is ever reset, so a reader never has
//! to reason about a window.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

/// Counters for one session and for the whole Gateway (same shape — a
/// session's numbers are the same questions asked about one node).
#[derive(Debug, Default)]
pub struct TunnelCounters {
    accepted: AtomicU64,
    rejected: AtomicU64,
    http_streams_opened: AtomicU64,
    http_requests: AtomicU64,
    http_failures: AtomicU64,
    http_replays: AtomicU64,
    /// Requests that had to QUEUE for a `MAX_HTTP_INFLIGHT_PER_NODE` permit
    /// (the pool was at cap when they arrived), and the milliseconds they
    /// spent queued in total — `wait_ms / waits` is the average queue delay.
    /// These two are the signal that the inflight valve, not the link, is
    /// what a slow page load is waiting on.
    http_pool_waits: AtomicU64,
    http_pool_wait_ms: AtomicU64,
    mqtt_bridges_opened: AtomicU64,
    mqtt_bridges_refused: AtomicU64,
    gateway_http_bridges_opened: AtomicU64,
    gateway_http_bridges_refused: AtomicU64,
    inbound_streams_refused: AtomicU64,
}

/// Point-in-time copy, serialisable for a debug surface or a log field.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct CountersSnapshot {
    pub accepted: u64,
    pub rejected: u64,
    pub http_streams_opened: u64,
    pub http_requests: u64,
    pub http_failures: u64,
    pub http_replays: u64,
    pub http_pool_waits: u64,
    pub http_pool_wait_ms: u64,
    pub mqtt_bridges_opened: u64,
    pub mqtt_bridges_refused: u64,
    pub gateway_http_bridges_opened: u64,
    pub gateway_http_bridges_refused: u64,
    pub inbound_streams_refused: u64,
}

impl TunnelCounters {
    /// The Gateway totals are bumped directly by pre-session events; the
    /// session's own copy goes through [`TunnelStats`] so both stay in step.
    fn bump(&self, pick: fn(&TunnelCounters) -> &AtomicU64) {
        pick(self).fetch_add(1, Ordering::Relaxed);
    }

    pub fn accepted(&self) {
        self.bump(|c| &c.accepted);
    }
    pub fn rejected(&self) {
        self.bump(|c| &c.rejected);
    }

    pub fn snapshot(&self) -> CountersSnapshot {
        CountersSnapshot {
            accepted: self.accepted.load(Ordering::Relaxed),
            rejected: self.rejected.load(Ordering::Relaxed),
            http_streams_opened: self.http_streams_opened.load(Ordering::Relaxed),
            http_requests: self.http_requests.load(Ordering::Relaxed),
            http_failures: self.http_failures.load(Ordering::Relaxed),
            http_replays: self.http_replays.load(Ordering::Relaxed),
            http_pool_waits: self.http_pool_waits.load(Ordering::Relaxed),
            http_pool_wait_ms: self.http_pool_wait_ms.load(Ordering::Relaxed),
            mqtt_bridges_opened: self.mqtt_bridges_opened.load(Ordering::Relaxed),
            mqtt_bridges_refused: self.mqtt_bridges_refused.load(Ordering::Relaxed),
            gateway_http_bridges_opened: self.gateway_http_bridges_opened.load(Ordering::Relaxed),
            gateway_http_bridges_refused: self.gateway_http_bridges_refused.load(Ordering::Relaxed),
            inbound_streams_refused: self.inbound_streams_refused.load(Ordering::Relaxed),
        }
    }
}

/// Where a caller bumps its counters: both the session's own numbers and the
/// Gateway totals, so a reader never has to sum sessions it can no longer
/// see (a superseded session's totals would otherwise vanish).
#[derive(Clone)]
pub struct TunnelStats {
    session: Arc<TunnelCounters>,
    global: Arc<TunnelCounters>,
}

impl TunnelStats {
    pub fn new(session: Arc<TunnelCounters>, global: Arc<TunnelCounters>) -> Self {
        Self { session, global }
    }

    /// This session's numbers so far.
    pub fn snapshot(&self) -> CountersSnapshot {
        self.session.snapshot()
    }

    fn both(&self, pick: fn(&TunnelCounters) -> &AtomicU64) {
        pick(&self.session).fetch_add(1, Ordering::Relaxed);
        pick(&self.global).fetch_add(1, Ordering::Relaxed);
    }

    pub fn accepted(&self) {
        self.both(|c| &c.accepted);
    }
    pub fn rejected(&self) {
        self.both(|c| &c.rejected);
    }
    pub fn http_stream_opened(&self) {
        self.both(|c| &c.http_streams_opened);
    }
    pub fn http_request(&self) {
        self.both(|c| &c.http_requests);
    }
    pub fn http_failure(&self) {
        self.both(|c| &c.http_failures);
    }
    pub fn http_replay(&self) {
        self.both(|c| &c.http_replays);
    }
    /// One request queued for an inflight permit, and how long it queued.
    pub fn http_pool_wait(&self, waited_ms: u64) {
        self.both(|c| &c.http_pool_waits);
        self.session
            .http_pool_wait_ms
            .fetch_add(waited_ms, Ordering::Relaxed);
        self.global
            .http_pool_wait_ms
            .fetch_add(waited_ms, Ordering::Relaxed);
    }
    pub fn mqtt_bridge_opened(&self) {
        self.both(|c| &c.mqtt_bridges_opened);
    }
    pub fn mqtt_bridge_refused(&self) {
        self.both(|c| &c.mqtt_bridges_refused);
    }
    pub fn gateway_http_bridge_opened(&self) {
        self.both(|c| &c.gateway_http_bridges_opened);
    }
    pub fn gateway_http_bridge_refused(&self) {
        self.both(|c| &c.gateway_http_bridges_refused);
    }
    pub fn inbound_stream_refused(&self) {
        self.both(|c| &c.inbound_streams_refused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bump_lands_in_both_the_session_and_the_totals() {
        let session = Arc::new(TunnelCounters::default());
        let global = Arc::new(TunnelCounters::default());
        let stats = TunnelStats::new(session.clone(), global.clone());

        stats.http_request();
        stats.http_request();
        stats.http_stream_opened();
        stats.mqtt_bridge_refused();
        stats.gateway_http_bridge_opened();
        stats.gateway_http_bridge_refused();
        stats.http_pool_wait(120);

        let s = session.snapshot();
        let g = global.snapshot();
        assert_eq!(s.http_requests, 2);
        assert_eq!(s.http_streams_opened, 1);
        assert_eq!(s.mqtt_bridges_refused, 1);
        assert_eq!(s.gateway_http_bridges_opened, 1);
        assert_eq!(s.gateway_http_bridges_refused, 1);
        assert_eq!(s.http_pool_waits, 1);
        assert_eq!(s.http_pool_wait_ms, 120);
        assert_eq!(s, g, "a single session's totals are the Gateway's totals");
    }
}
