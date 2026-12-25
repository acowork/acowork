//! Per-tunnel bandwidth governance for relay byte pipes.
//!
//! One device tunnel is one WebSocket, and everything a gateway serves to its
//! desktops shares it: HTTP requests, SSE streams, MQTT keep-alives, a 60 MiB
//! document upload. Without a governor the bulk transfer fills the socket's
//! send buffer and every small frame — the 5 s MQTT PINGREQ in particular —
//! waits behind megabytes of queued bytes until the keep-alive expires and the
//! whole tunnel is declared dead. That failure was observed in the field
//! (upload a large PDF over the relay → the bot's MQTT client drops, the bot
//! shows `stopped`, then reconnects seconds later).
//!
//! The rule here is a share, not a ceiling: each active pipe may move
//! `capacity × HEADROOM ÷ active_pipes` bytes per second. A lone transfer gets
//! 75 % of the link (the rest is headroom the small frames live in); five at
//! once get 15 % each, so no single stream can starve the tunnel.
//!
//! Capacity is measured, never configured: the governor watches the aggregate
//! throughput of the whole tunnel in 500 ms windows and takes the peak it has
//! seen as the link's capacity. It never lowers that estimate from a window in
//! which a pipe was held back — a limited pipe is *why* the sample is low, and
//! feeding that back would ratchet the share down to nothing.
//!
//! ponytail: two known ceilings, both deliberate.
//! 1. A link that degrades permanently while traffic is limited keeps its old
//!    (too high) estimate: every window stays throttled, so no downward
//!    correction ever runs. The streams remain fairly shared, at up to ~1.3×
//!    what the link can carry. Upgrading means probing a slow-down signal
//!    from the socket, not another heuristic here.
//! 2. Pacing sleeps inside the copy loop, so a paced direction delays the
//!    other direction's next read by up to one chunk's worth of time (16 KiB ÷
//!    its share — tens of ms in practice). Splitting the loop per direction
//!    removes that, and it costs a task per pipe.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;

/// Fraction of the tunnel one pipe's share is computed from. The remainder is
/// the headroom small frames (yamux control, MQTT keep-alive) live in.
const HEADROOM: f64 = 0.75;

/// Measurement window: short enough to notice a link changing speed within a
/// second, long enough that one 16 KiB chunk does not dominate the sample.
const WINDOW: Duration = Duration::from_millis(500);

/// A window with less traffic than this teaches nothing about capacity — a
/// couple of MQTT pings over 500 ms must never become the tunnel's rating.
const MIN_SAMPLE: u64 = 64 * 1024;

/// Never pace a pipe below this (bytes/s): an over-divided share must not park
/// a transfer, and a mis-measured tiny capacity must not freeze the tunnel.
const MIN_RATE: f64 = 16.0 * 1024.0;

#[derive(Default)]
struct Inner {
    /// Observed tunnel capacity in bytes/s. 0.0 = not measured yet → no pacing.
    capacity: f64,
    /// Bytes moved in the current window.
    bytes: u64,
    /// Start of the current measurement window (`None` until the first byte).
    window_start: Option<Instant>,
    /// A pipe was held back during this window.
    throttled: bool,
    /// Pipes that moved bytes in this window — the divisor of the share.
    ///
    /// Counting *open* pipes instead was the obvious first cut and it is
    /// wrong: a desktop holds half a dozen idle keep-alive connections plus
    /// its MQTT stream, so one real transfer would divide the tunnel by every
    /// parked socket and crawl at the floor rate with the link idle.
    busy: HashSet<u64>,
    /// Id source for pipes.
    next_id: u64,
}

impl Inner {
    /// Per-pipe bytes/s right now (0.0 = don't pace yet).
    fn share(&self) -> f64 {
        if self.capacity <= 0.0 {
            return 0.0;
        }
        (self.capacity * HEADROOM / self.busy.len().max(1) as f64).max(MIN_RATE)
    }

    /// Account `bytes` moved, rolling the window when it has run long enough,
    /// and return the per-pipe share to pace against.
    fn record(&mut self, id: u64, bytes: u64, now: Instant) -> f64 {
        self.bytes += bytes;
        match self.window_start {
            Some(start) if now.saturating_duration_since(start) >= WINDOW => self.close_window(now),
            None => self.window_start = Some(now),
            _ => {}
        }
        self.busy.insert(id);
        self.share()
    }

    fn close_window(&mut self, now: Instant) {
        let start = self.window_start.unwrap_or(now);
        let elapsed = now.saturating_duration_since(start).as_secs_f64();
        if elapsed > 0.0 && self.bytes >= MIN_SAMPLE {
            let observed = self.bytes as f64 / elapsed;
            if observed > self.capacity {
                // Faster than we thought: the link can do this much.
                self.capacity = observed;
            } else if !self.throttled {
                // Nobody was held back, yet the link moved less than it used
                // to → the link itself got slower. Follow it half-way.
                self.capacity = 0.5 * self.capacity + 0.5 * observed;
            }
        }
        self.bytes = 0;
        self.throttled = false;
        self.busy.clear();
        self.window_start = Some(now);
    }
}

/// One tunnel's bandwidth state, shared by every pipe opened through it.
#[derive(Default)]
pub struct BandwidthGovernor {
    inner: Mutex<Inner>,
}

impl BandwidthGovernor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Hand out a pacer for one pipe. A pipe only takes a share once it moves
    /// bytes, so an idle connection costs the others nothing.
    pub fn pipe(&self) -> PipeRate<'_> {
        let mut inner = self.lock();
        inner.next_id += 1;
        let id = inner.next_id;
        drop(inner);
        PipeRate {
            gov: self,
            id,
            next_at: None,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A poisoned lock only means another pipe panicked while measuring;
        // the counters are still usable, and refusing to pace would be worse.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One pipe's pacer: `pace(bytes).await` before writing a chunk.
pub struct PipeRate<'a> {
    gov: &'a BandwidthGovernor,
    /// Identity for the busy set; the governor has no other use for it.
    id: u64,
    /// Earliest instant the next chunk may go out (`None` = immediately).
    next_at: Option<Instant>,
}

impl PipeRate<'_> {
    /// Hold the pipe until sending `bytes` fits its share of the tunnel.
    pub async fn pace(&mut self, bytes: usize) {
        let now = Instant::now();
        let rate = {
            let mut inner = self.gov.lock();
            inner.record(self.id, bytes as u64, now)
        };
        if rate <= 0.0 {
            return; // capacity unknown: let the first real transfer measure it
        }
        let need = Duration::from_secs_f64(bytes as f64 / rate);
        let start = self.next_at.map_or(now, |at| at.max(now));
        let target = start + need;
        self.next_at = Some(target);
        if target > now {
            // We are the reason this window may sample low — say so before the
            // window closes, or the governor reads our own delay as a slow link.
            self.gov.lock().throttled = true;
            tokio::time::sleep_until(target).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One full measurement window on an explicit clock: `bytes` moved over
    /// `WINDOW` starting at `start` → capacity ends up ~2× that rate. Returns
    /// the per-pipe share after the window closed.
    fn window(gov: &BandwidthGovernor, start: Instant, bytes: u64, throttled: bool) -> f64 {
        let share = {
            let mut inner = gov.lock();
            inner.window_start = Some(start);
            inner.bytes = 0;
            inner.throttled = throttled;
            inner.record(0, bytes, start);
            inner.record(0, 1, start + WINDOW)
        };
        gov.lock().window_start = None; // let the next window open on its own
        share
    }

    fn measure(gov: &BandwidthGovernor, bytes: u64) -> f64 {
        window(gov, Instant::now(), bytes, false)
    }

    #[tokio::test]
    async fn the_first_transfer_runs_free_then_one_pipe_gets_headroom_of_capacity() {
        let gov = BandwidthGovernor::new();
        let _pipe = gov.pipe();
        // Nothing measured yet → no pacing at all.
        assert_eq!(gov.lock().record(0, 1000, Instant::now()), 0.0);
        // 2 MiB in a full window → capacity ≈ 4 MiB/s, the lone pipe gets 75 %.
        let share = measure(&gov, 2 * 1024 * 1024);
        let capacity = 2.0 * 1024.0 * 1024.0 / WINDOW.as_secs_f64();
        assert!(
            (share - capacity * HEADROOM).abs() < capacity * 0.05,
            "share {share} should be ~75% of {capacity}"
        );
    }

    #[tokio::test]
    async fn more_pipes_means_a_smaller_share_each() {
        let gov = BandwidthGovernor::new();
        let alone = measure(&gov, 4 * 1024 * 1024); // ~16 MiB/s capacity, 1 pipe
        let mut pipes: Vec<_> = (0..4).map(|_| gov.pipe()).collect();
        for p in &mut pipes {
            p.pace(1).await; // moving a byte is what takes a share
        }
        let shared = gov.lock().share();
        assert!(shared < alone / 3.5, "4 busy pipes: {shared} vs {alone}");
        assert!(shared >= MIN_RATE);
    }

    /// Parked connections (a desktop keeps several keep-alive sockets plus its
    /// MQTT stream open) must not divide the share of the one transfer that is
    /// actually moving.
    #[tokio::test]
    async fn idle_pipes_do_not_dilute_a_transfer() {
        let gov = BandwidthGovernor::new();
        let alone = measure(&gov, 4 * 1024 * 1024);
        let mut parked: Vec<_> = (0..8).map(|_| gov.pipe()).collect();
        assert_eq!(gov.lock().share(), alone, "8 idle pipes cost nothing");
        parked[0].pace(1).await; // …until one of them starts moving bytes
        assert!(gov.lock().share() < alone, "a busy pipe halves the share");
    }

    #[tokio::test]
    async fn a_throttled_window_never_lowers_the_estimate() {
        let gov = BandwidthGovernor::new();
        let _pipe = gov.pipe();
        let t0 = Instant::now();
        let full = window(&gov, t0, 4 * 1024 * 1024, false);
        // A throttled window that moved only a quarter as much: nobody can tell
        // whether the link got slower or we held it back — so believe nothing.
        let after = window(&gov, t0 + WINDOW, 1024 * 1024, true);
        assert_eq!(full, after, "capacity must not follow our own limiting down");
        // Same low sample, nobody was limited → the link itself got slower.
        let slower = window(&gov, t0 + 2 * WINDOW, 1024 * 1024, false);
        assert!(
            slower < full,
            "{slower} should drop after an unthrottled low window (was {full})"
        );
    }

    /// A paced pipe actually waits — the whole point: bytes leave no faster
    /// than the pipe's share of the measured tunnel.
    #[tokio::test]
    async fn pace_holds_a_transfer_to_its_share() {
        let gov = BandwidthGovernor::new();
        let mut pipe = gov.pipe();
        // ~256 KiB/s capacity → one pipe's share is ~192 KiB/s → a 16 KiB
        // chunk takes ~80 ms.
        measure(&gov, 128 * 1024);
        let started = Instant::now();
        pipe.pace(16 * 1024).await;
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(40) && waited <= Duration::from_secs(2),
            "16 KiB at ~192 KiB/s waited {waited:?}"
        );
    }
}
