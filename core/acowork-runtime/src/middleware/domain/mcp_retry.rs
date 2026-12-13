//! Automatic retry of a failed MCP connect pass, and the pass generation that
//! keeps two overlapping passes from fighting over the same state.
//!
//! Why this exists: on 2026-12-06 a system sleep/wake made the Runtime reconnect
//! MCP about one second before the NIC was routable again. All four servers
//! failed (`os error 10065` / DNS `11001`), nothing retried, and the Tools panel
//! showed three enabled servers with no tools for **3.5 hours** until the user
//! pressed 连接 by hand — the failure was visible only in this process's log.
//!
//! The fact behind the bug is not "one connect failed": a connect that runs in
//! the seconds after wake runs against a network that does not exist yet. That
//! is a temporary condition, and a server whose switch is on must heal itself
//! instead of waiting for a human. So the pass stays exactly as it is
//! ([`crate::middleware::domain::tools::mcp_manager::connect_mcp_with_reconcile_and_filter`], one
//! funnel for startup / hot reload / panel retry) and this module only owns
//! *when the next one runs* — plus, because passes are not serialized, *which
//! result is the current one*.
//!
//! ## Pass generations
//!
//! Passes overlap in practice: at boot the startup pass is still handshaking
//! when the MQTT catalogue arrives and triggers a hot-reload pass (2026-12-06
//! log, `Synced MCP catalog` + `MCP config change` in the same millisecond).
//! Results are delivered over one channel with no ordering guarantee, so a
//! late, stale failure could overwrite the state a newer pass already applied —
//! the panel would show `retrying` for a server that just connected. Every pass
//! therefore carries an id from [`next_pass_id`], and the consumer applies only
//! [`RetrySupervisor::admit`]ed ones (newest wins). This also disposes of an
//! abandoned pass: once a newer id has been applied, the runaway's result can
//! never land.
//!
//! Layering: reusable middleware. No I/O, no task spawning, no status writes —
//! [`RetrySupervisor`] is a pure schedule the caller drives from its own
//! `select!` (`startup/gateway_loop.rs`), which keeps cancellation trivial: a
//! config change or a manual reconnect just calls [`RetrySupervisor::reset`]
//! and the pending timer disappears with the branch's next poll.
//!
//! Backoff is capped, never abandoned: 5s → 15s → 45s → 2min → 5min, then 5min
//! forever. A laptop can stay offline overnight; giving up would recreate the
//! original bug one hour later.
//!
//! ponytail: a retry re-runs the **whole** pass, so while one server is
//! permanently misconfigured the healthy ones are re-handshaked once per slow
//! probe (≤ 5min apart) and `agent_mcp_tools.json` is rewritten with them.
//! Ceiling: retrying only the failed subset would need a registry merge plus a
//! subset-aware `reconcile_and_persist_mcp_tools` — a partial pass would
//! otherwise prune every other server's tool rows. Deliberate trade: a
//! resurrected panel is worth one handshake per broken server, and the slow
//! phase is logged as such (see [`ScheduledRetry::is_slow_phase`]).

use std::sync::atomic::{AtomicU64, Ordering};

use tokio::time::{Duration, Instant};

/// Identity of one connect pass. Issued when the pass starts, monotonic.
pub type PassId = u64;

/// Issue the id of the pass that is about to start. Process-wide: the caller
/// only ever needs to know which of two results is the newer one.
pub fn next_pass_id() -> PassId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Delay before the 1st, 2nd, … automatic retry. The last value repeats.
pub const RETRY_DELAYS_MS: &[u64] = &[5_000, 15_000, 45_000, 120_000, 300_000];

/// A pass that has been running this long is presumed lost (a hypothetical
/// never-returning handshake). Waiting on it forever would silently disable the
/// very healing this module exists for, so the retry goes ahead without it.
pub const PASS_ABANDON_MS: u64 = 120_000;

/// From this delay on the fast heals are spent and we are only probing.
pub const SLOW_PHASE_DELAY_MS: u64 = 300_000;

/// One scheduled automatic retry, as the caller needs to know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledRetry {
    /// 1-based number of the retry that will run.
    pub attempt: u32,
    /// Delay from the failed pass to that retry.
    pub delay_ms: u64,
}

impl ScheduledRetry {
    /// True once the backoff has reached its floor: the panel has been broken
    /// for a while, so the caller logs this one differently.
    pub fn is_slow_phase(&self) -> bool {
        self.delay_ms >= SLOW_PHASE_DELAY_MS
    }
}

/// What a woken retry timer means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryTick {
    /// Nothing armed — the branch should not have fired.
    Idle,
    /// The armed retry was postponed: another pass is still running.
    Postponed,
    /// The armed retry runs now as retry number N.
    Start(u32),
    /// The pass we were waiting on never returned; a new one runs now. Its
    /// late result, if it ever lands, is dropped by [`RetrySupervisor::admit`].
    Abandoned,
}

/// Owns the retry schedule of the MCP connect funnel and the generation order
/// of its passes.
///
/// Lifecycle: built once by the gateway loop, then fed every pass result
/// ([`admit`](Self::admit), [`on_pass_finished`](Self::on_pass_finished)) and
/// polled through [`deadline`](Self::deadline) / [`take_due`](Self::take_due).
#[derive(Debug, Default)]
pub struct RetrySupervisor {
    /// 1-based number of the retry that is armed (0 = nothing armed).
    attempt: u32,
    /// When that retry should run.
    deadline: Option<Instant>,
    /// A pass is running right now (startup, hot reload, panel retry or an
    /// earlier automatic retry). A second pass would race it for
    /// `agent_mcp_tools.json`, so a due retry waits — but not forever.
    in_flight_since: Option<Instant>,
    /// Newest pass generation applied so far.
    last_applied: PassId,
}

impl RetrySupervisor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Should this pass result be applied? Newest wins: a result from a pass
    /// older than one already applied is stale by construction and is dropped
    /// (applying it would show a failure the newer pass has already fixed).
    pub fn admit(&mut self, id: PassId) -> bool {
        if id <= self.last_applied {
            return false;
        }
        self.last_applied = id;
        true
    }

    /// Feed the outcome of the pass just admitted. A failure arms the next
    /// retry; a clean pass clears the schedule.
    ///
    /// `failed` means "at least one server of this pass failed" — the servers
    /// that connected are done, and re-running the whole pass is the only way
    /// to reach the rest (see the module ceiling note).
    pub fn on_pass_finished(&mut self, failed: bool) -> Option<ScheduledRetry> {
        self.in_flight_since = None;
        if !failed {
            self.attempt = 0;
            self.deadline = None;
            return None;
        }
        self.attempt = self.attempt.saturating_add(1);
        let delay_ms = delay_for(self.attempt);
        self.deadline = Some(Instant::now() + Duration::from_millis(delay_ms));
        Some(ScheduledRetry {
            attempt: self.attempt,
            delay_ms,
        })
    }

    /// Note that a pass is in flight, either one this module armed or one
    /// started by someone else (startup, config change, panel retry), so a due
    /// retry does not run on top of it.
    pub fn note_pass_started(&mut self) {
        self.in_flight_since = Some(Instant::now());
    }

    /// Cancel any armed retry and forget the in-flight pass — a fresh pass is
    /// about to start and its result re-arms from scratch. The applied
    /// generation order survives: it is not retry state.
    pub fn reset(&mut self) {
        self.attempt = 0;
        self.deadline = None;
        self.in_flight_since = None;
    }

    /// The instant the caller should wake for, if a retry is armed.
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Claim the due retry, if it is time.
    ///
    /// While another pass is in flight the retry is re-armed a short step
    /// later rather than dropped or run concurrently; once that pass has been
    /// in flight longer than [`PASS_ABANDON_MS`] it is treated as lost and
    /// [`RetryTick::Abandoned`] lets the caller start a new one anyway.
    pub fn take_due(&mut self, now: Instant) -> RetryTick {
        let Some(deadline) = self.deadline else {
            return RetryTick::Idle;
        };
        if now < deadline {
            return RetryTick::Postponed;
        }
        let abandoned = match self.in_flight_since {
            Some(since) => {
                if now.saturating_duration_since(since) < Duration::from_millis(PASS_ABANDON_MS) {
                    self.deadline = Some(now + Duration::from_millis(delay_for(1)));
                    return RetryTick::Postponed;
                }
                self.in_flight_since = None;
                true
            }
            None => false,
        };
        self.deadline = None;
        self.in_flight_since = Some(now);
        if abandoned {
            RetryTick::Abandoned
        } else {
            RetryTick::Start(self.attempt)
        }
    }
}

/// Backoff for 1-based `attempt`, clamped to the last configured delay.
pub fn delay_for(attempt: u32) -> u64 {
    let idx = attempt.saturating_sub(1) as usize;
    let last = RETRY_DELAYS_MS.len() - 1;
    RETRY_DELAYS_MS[idx.min(last)]
}

/// Sleep until the caller's armed deadline; never resolves when none is armed,
/// so it can sit in a `tokio::select!` branch as a permanently pending future.
pub async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_successful_pass_arms_nothing() {
        let mut sup = RetrySupervisor::new();
        assert_eq!(sup.on_pass_finished(false), None);
        assert_eq!(sup.deadline(), None);
    }

    #[test]
    fn a_failed_pass_arms_the_first_delay() {
        let mut sup = RetrySupervisor::new();
        let sched = sup
            .on_pass_finished(true)
            .expect("a failure must arm a retry");
        assert_eq!(sched.attempt, 1);
        assert_eq!(sched.delay_ms, RETRY_DELAYS_MS[0]);
        assert!(!sched.is_slow_phase());
        assert!(sup.deadline().is_some());
    }

    #[test]
    fn backoff_grows_then_stops_growing() {
        let mut sup = RetrySupervisor::new();
        let scheds: Vec<ScheduledRetry> = (0..RETRY_DELAYS_MS.len() + 2)
            .filter_map(|_| sup.on_pass_finished(true))
            .collect();
        let delays: Vec<u64> = scheds.iter().map(|s| s.delay_ms).collect();
        assert_eq!(&delays[..RETRY_DELAYS_MS.len()], RETRY_DELAYS_MS);
        // Never abandons: past the last configured delay it repeats it.
        let last = *RETRY_DELAYS_MS.last().unwrap();
        assert_eq!(delays[RETRY_DELAYS_MS.len()], last);
        assert_eq!(delays[RETRY_DELAYS_MS.len() + 1], last);
        // The caller can tell the fast heals are spent.
        assert!(scheds.last().unwrap().is_slow_phase());
    }

    #[test]
    fn a_success_after_failures_clears_the_schedule() {
        let mut sup = RetrySupervisor::new();
        sup.on_pass_finished(true);
        sup.on_pass_finished(true);
        assert_eq!(sup.on_pass_finished(false), None);
        assert_eq!(
            sup.deadline(),
            None,
            "a connected server must not keep retrying"
        );
        // The counter restarts after a success.
        assert_eq!(sup.on_pass_finished(true).unwrap().attempt, 1);
    }

    #[test]
    fn a_retry_does_not_fire_before_its_deadline() {
        let mut sup = RetrySupervisor::new();
        sup.on_pass_finished(true);
        let now = Instant::now();
        assert_eq!(sup.take_due(now), RetryTick::Postponed);
        let after = now + Duration::from_millis(RETRY_DELAYS_MS[0] + 1);
        assert_eq!(sup.take_due(after), RetryTick::Start(1));
        // Taken exactly once: the next one waits for this pass's result.
        assert_eq!(sup.take_due(after), RetryTick::Idle);
    }

    #[test]
    fn a_retry_waits_while_another_pass_is_in_flight() {
        let mut sup = RetrySupervisor::new();
        sup.on_pass_finished(true);
        sup.note_pass_started();
        let after = Instant::now() + Duration::from_millis(RETRY_DELAYS_MS[0] + 1);
        assert_eq!(
            sup.take_due(after),
            RetryTick::Postponed,
            "must not run two passes at once"
        );
        assert!(sup.deadline().is_some(), "it is postponed, not dropped");
    }

    #[test]
    fn a_pass_that_never_returns_is_abandoned_rather_than_waited_on_forever() {
        let mut sup = RetrySupervisor::new();
        sup.on_pass_finished(true);
        sup.note_pass_started();
        let stuck = Instant::now() + Duration::from_millis(PASS_ABANDON_MS + 1);
        assert_eq!(sup.take_due(stuck), RetryTick::Abandoned);
    }

    #[test]
    fn a_manual_reconnect_cancels_the_armed_retry() {
        let mut sup = RetrySupervisor::new();
        sup.on_pass_finished(true);
        sup.reset();
        assert_eq!(sup.deadline(), None);
        assert_eq!(
            sup.take_due(Instant::now() + Duration::from_secs(600)),
            RetryTick::Idle
        );
    }

    #[test]
    fn a_stale_pass_result_is_dropped_in_favour_of_the_newer_one() {
        let mut sup = RetrySupervisor::new();
        // Boot: startup pass (1) and the catalogue-driven pass (2) overlap and
        // the newer one reports first.
        assert!(sup.admit(2));
        assert!(
            !sup.admit(1),
            "the older pass must not overwrite what pass 2 applied"
        );
        // A later retry (3) is accepted again.
        assert!(sup.admit(3));
    }

    #[test]
    fn the_abandoned_pass_loses_to_the_one_that_replaced_it() {
        let mut sup = RetrySupervisor::new();
        sup.on_pass_finished(true);
        sup.note_pass_started();
        let stuck = Instant::now() + Duration::from_millis(PASS_ABANDON_MS + 1);
        assert_eq!(sup.take_due(stuck), RetryTick::Abandoned);
        // The replacement pass applies; the runaway's late result, if it ever
        // lands, is now stale and cannot overwrite it.
        assert!(sup.admit(2));
        assert!(!sup.admit(1));
    }

    #[test]
    fn admitting_a_pass_survives_a_manual_reset() {
        let mut sup = RetrySupervisor::new();
        assert!(sup.admit(5));
        sup.reset();
        assert!(
            !sup.admit(5),
            "reset clears the schedule, not the generation order"
        );
        assert!(sup.admit(6));
    }

    #[tokio::test(start_paused = true)]
    async fn wait_until_resolves_at_the_deadline_and_parks_forever_without_one() {
        let deadline = Instant::now() + Duration::from_millis(5_000);
        // Would hang without the paused clock advancing, which is the point.
        wait_until(Some(deadline)).await;
        assert!(Instant::now() >= deadline);

        // No deadline: the future must never resolve.
        let parked = tokio::time::timeout(Duration::from_secs(3_600), wait_until(None)).await;
        assert!(parked.is_err(), "an unarmed retry must stay pending");
    }
}