//! The session table: the per-node ceiling, the timeouts, and the hooks the
//! two HTTP session endpoints use (ADR-130 §5.4, §8).
//!
//! ## The slot is held by a guard, not by a counter
//!
//! [`SessionGuard`] removes its own entry in `Drop`. Every exit path — the
//! client vanishing, the shell exiting, a timeout, a kill from the session
//! list, a panic inside the session task — unwinds through that `Drop`, so
//! [`MAX_SESSIONS_PER_NODE`](super::limits::MAX_SESSIONS_PER_NODE) is a real
//! ceiling rather than a wish. A hand-rolled `acquire`/`release` pair is how
//! this kind of limit leaks one slot per crash until the machine needs a
//! restart.
//!
//! ## Timestamps
//!
//! Activity is tracked as monotonic offsets from the session start
//! (`Instant`), so a clock change cannot make a session look 20 minutes idle.
//! The wall-clock start time is stored separately, because the session list
//! is shown to a human who compares it with their own watch.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use uuid::Uuid;

use super::limits::SessionLimits;
use super::protocol::ExitReason;

/// Where one session is in its life (ADR-130 §5.4).
///
/// The states exist because the interesting failures are *ordering* failures:
/// a kill that lands before the PTY is up, an `exit` frame that must be sent
/// exactly once, a session that must leave the table without the ceiling
/// leaking a slot. Expressing that as three booleans (`ready`, `stopping`,
/// `closed`) is how you get a session that is "ready and closed" and no way to
/// say which won. Transitions are forward-only and checked — an illegal one is
/// logged and ignored, never silently applied.
///
/// ```text
///      acquire
///         │
///         ▼
///    ┌──────────┐  ready frame sent   ┌───────┐  stop requested or    ┌──────────┐
///    │ Spawning │ ──────────────────► │ Ready │  the shell exited  ─► │ Draining │
///    └──────────┘                     └───────┘                       └──────────┘
///         │                                  │                              │
///         │ stop requested                   │                              │ exit sent,
///         └──────────────────────────────────┴──────────────────────────────┴─► Closed
/// ```
///
/// `Draining` is entered by the session task itself, so a kill that arrives
/// while `Spawning` is *remembered* (see [`ShellSession::request_stop`]) and
/// acted on as soon as the task reaches its first teardown opportunity — it
/// cannot be lost between the slot and the loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// Slot taken, PTY not confirmed to the client yet.
    Spawning = 0,
    /// `ready` was sent: the client holds a live terminal.
    Ready = 1,
    /// Ending: `exit` is being emitted and the socket closed.
    Draining = 2,
    /// Done. Never listed — the guard removes the row — but it is a real state
    /// so the closing log can say what the session ended as.
    Closed = 3,
}

impl SessionState {
    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Ready,
            2 => Self::Draining,
            3 => Self::Closed,
            _ => Self::Spawning,
        }
    }

    /// The transition table, in one place. `Spawning → Draining` is legal
    /// because a session that never got ready still has to be reclaimed;
    /// skipping `Draining` (e.g. `Spawning → Closed`) is not, because it would
    /// mean leaving without sending `exit`.
    fn may_follow(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Spawning, Self::Ready)
                | (Self::Spawning, Self::Draining)
                | (Self::Ready, Self::Draining)
                | (Self::Draining, Self::Closed)
        )
    }
}

/// What the caller knows when it asks for a slot.
#[derive(Debug, Clone)]
pub struct ShellMeta {
    /// The user who opened it (audit only — authorization happened in the
    /// Gateway, ADR-130 D2).
    pub subject: Option<String>,
    pub cols: u16,
    pub rows: u16,
}

/// One live session.
pub struct ShellSession {
    pub id: Uuid,
    pub subject: Option<String>,
    /// Monotonic creation order, assigned by the registry. Wall-clock
    /// milliseconds tie for sessions opened in the same tick, so the list
    /// would otherwise come back in map order.
    seq: u64,
    started: Instant,
    started_wall_ms: u64,
    /// Monotonic ms since `started`.
    last_input_ms: AtomicU64,
    last_output_ms: AtomicU64,
    cols: AtomicU16,
    rows: AtomicU16,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    /// The lifecycle position — see [`SessionState`]. `u8` in an atomic because
    /// the kill path (another task) and the session task both move it.
    state: std::sync::atomic::AtomicU8,
    /// Set by [`ShellRegistry::kill`] / [`ShellRegistry::shutdown_all`]
    /// before the notify, so a waiter that arrives late still sees it.
    stop: AtomicBool,
    stop_reason: Mutex<Option<ExitReason>>,
    stop_notify: tokio::sync::Notify,
}

fn now_ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

fn wall_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl ShellSession {
    fn new(meta: ShellMeta, seq: u64) -> Self {
        let now = Instant::now();
        Self {
            id: Uuid::new_v4(),
            subject: meta.subject,
            seq,
            started: now,
            started_wall_ms: wall_clock_ms(),
            last_input_ms: AtomicU64::new(0),
            last_output_ms: AtomicU64::new(0),
            cols: AtomicU16::new(meta.cols),
            rows: AtomicU16::new(meta.rows),
            bytes_in: AtomicU64::new(0),
            bytes_out: AtomicU64::new(0),
            state: std::sync::atomic::AtomicU8::new(SessionState::Spawning as u8),
            stop: AtomicBool::new(false),
            stop_reason: Mutex::new(None),
            stop_notify: tokio::sync::Notify::new(),
        }
    }

    pub fn state(&self) -> SessionState {
        SessionState::from_u8(self.state.load(Ordering::SeqCst))
    }

    /// Move one step forward. Staying put is a no-op, not a violation — two
    /// tasks are allowed to notice the same ending (`kill` and the session task
    /// itself), and both must be able to say "we are draining" without one of
    /// them logging a lie.
    ///
    /// `false` means the move was illegal and was *not*
    /// applied — the caller is out of order, which is a bug worth a log line,
    /// not a state worth corrupting.
    pub fn advance(&self, next: SessionState) -> bool {
        let next_raw = next as u8;
        let mut current = self.state.load(Ordering::SeqCst);
        loop {
            let current_state = SessionState::from_u8(current);
            if current_state == next {
                return true;
            }
            if !current_state.may_follow(next) {
                tracing::warn!(
                    target: "shell",
                    session_id = %self.id,
                    from = ?current_state,
                    to = ?next,
                    "shell: illegal session state transition ignored"
                );
                return false;
            }
            match self.state.compare_exchange(
                current,
                next_raw,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual, // another writer moved it; retry
            }
        }
    }

    /// Enter `Draining` from wherever the session is (idempotent).
    ///
    /// This is the *only* way to start ending a session, so "requested to stop"
    /// and "the task is winding down" can never disagree for longer than one
    /// atomic: the owner's kill marks it, and the session task's own teardown
    /// path marks it too, whichever lands first.
    pub fn begin_drain(&self) -> bool {
        self.advance(SessionState::Draining)
    }

    /// Whether this session may still take input. A draining session must not
    /// forward keystrokes to a PTY that is being killed — the answer is the
    /// state, not a guess about timing.
    pub fn accepts_input(&self) -> bool {
        matches!(self.state(), SessionState::Ready)
    }

    pub fn touch_input(&self, bytes: usize) {
        self.last_input_ms.store(now_ms(self.started), Ordering::Relaxed);
        self.bytes_in.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub fn touch_output(&self, bytes: usize) {
        self.last_output_ms
            .store(now_ms(self.started), Ordering::Relaxed);
        self.bytes_out.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub fn set_size(&self, cols: u16, rows: u16) {
        self.cols.store(cols, Ordering::Relaxed);
        self.rows.store(rows, Ordering::Relaxed);
    }

    /// How long since *either* direction carried bytes. A build that prints
    /// for an hour is not idle; a silent session is.
    pub fn idle_for(&self) -> Duration {
        let last = self
            .last_input_ms
            .load(Ordering::Relaxed)
            .max(self.last_output_ms.load(Ordering::Relaxed));
        Duration::from_millis(now_ms(self.started).saturating_sub(last))
    }

    pub fn age(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn bytes(&self) -> (u64, u64) {
        (
            self.bytes_in.load(Ordering::Relaxed),
            self.bytes_out.load(Ordering::Relaxed),
        )
    }

    /// Ask the session task to stop, with the reason reported in `exit`.
    /// Idempotent; the first reason wins.
    pub fn request_stop(&self, reason: ExitReason) {
        {
            let mut slot = self.stop_reason.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                *slot = Some(reason);
            }
        }
        // Order matters: the reason is visible before the state says "ending",
        // so a reader that sees `Draining` can already read why.
        self.begin_drain();
        self.stop.store(true, Ordering::SeqCst);
        self.stop_notify.notify_waiters();
    }

    /// Resolve when a stop was requested, yielding its reason.
    ///
    /// The flag is re-checked after `notified()` on purpose: `Notify` does not
    /// latch, so a `request_stop` that landed between the flag test and the
    /// await would otherwise be lost and the session would hang until the
    /// idle timeout.
    pub async fn stopped(&self) -> ExitReason {
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return self
                    .stop_reason
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .unwrap_or(ExitReason::Killed);
            }
            self.stop_notify.notified().await;
        }
    }

    fn view(&self) -> SessionView {
        let (bytes_in, bytes_out) = self.bytes();
        let last = self
            .last_input_ms
            .load(Ordering::Relaxed)
            .max(self.last_output_ms.load(Ordering::Relaxed));
        SessionView {
            session_id: self.id.to_string(),
            subject: self.subject.clone(),
            started_at_ms: self.started_wall_ms as i64,
            last_activity_ms: (self.started_wall_ms + last) as i64,
            cols: self.cols.load(Ordering::Relaxed),
            rows: self.rows.load(Ordering::Relaxed),
            bytes_in,
            bytes_out,
            state: self.state(),
        }
    }
}

/// The session list entry — also the audit record (who opened what, when,
/// and how much traffic it carried; never *what* was typed).
#[derive(Debug, Clone, Serialize)]
pub struct SessionView {
    pub session_id: String,
    pub subject: Option<String>,
    pub started_at_ms: i64,
    pub last_activity_ms: i64,
    pub cols: u16,
    pub rows: u16,
    pub bytes_in: u64,
    pub bytes_out: u64,
    /// Lets the owner see *what* a listed session is doing, not just that a
    /// row exists: a session stuck in `spawning` is a PTY that never came up.
    pub state: SessionState,
}

/// The per-node table.
pub struct ShellRegistry {
    inner: Mutex<HashMap<Uuid, Arc<ShellSession>>>,
    /// Creation counter for [`ShellSession::seq`].
    next_seq: AtomicU64,
    max: usize,
    /// `false` = the node was started with `--no-shell` (or a test helper
    /// wants a table that can never take a slot).
    enabled: bool,
    /// Timeouts every session in this table obeys. Production is
    /// `SessionLimits::default()`; the end-to-end tests compress them so the
    /// idle/lifetime reclaim paths are provable in seconds (ADR-130 §5.6).
    limits: SessionLimits,
}

pub type SharedShellRegistry = Arc<ShellRegistry>;

impl ShellRegistry {
    pub fn new(max: usize) -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            next_seq: AtomicU64::new(0),
            max,
            enabled: true,
            limits: SessionLimits::default(),
        }
    }

    /// A table with compressed timeouts — tests only, never the daemon.
    pub fn with_limits(max: usize, limits: SessionLimits) -> Self {
        Self {
            limits,
            ..Self::new(max)
        }
    }

    /// A registry that refuses every acquire — used by test helpers so they
    /// never depend on whether a shell exists on the build machine.
    pub fn disabled() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            next_seq: AtomicU64::new(0),
            max: 0,
            enabled: false,
            limits: SessionLimits::default(),
        }
    }

    pub fn disabled_shared() -> SharedShellRegistry {
        Arc::new(Self::disabled())
    }

    /// Take a slot, or `None` when the node is at its ceiling / disabled.
    ///
    /// `self: &Arc<Self>` because the returned guard must own a handle to the
    /// table it will remove itself from.
    pub fn try_acquire(self: &Arc<Self>, meta: ShellMeta) -> Option<SessionGuard> {
        if !self.enabled {
            return None;
        }
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let session = Arc::new(ShellSession::new(meta, seq));
        {
            let mut table = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if table.len() >= self.max {
                return None;
            }
            table.insert(session.id, session.clone());
        }
        Some(SessionGuard {
            registry: self.clone(),
            session,
        })
    }

    /// Every session on this machine (the audit/owner view).
    pub fn sessions(&self) -> Vec<SessionView> {
        let table = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows: Vec<(u64, SessionView)> =
            table.values().map(|s| (s.seq, s.view())).collect();
        rows.sort_by_key(|(seq, _)| *seq);
        let views: Vec<SessionView> = rows.into_iter().map(|(_, v)| v).collect();
        views
    }

    /// The timeouts sessions from this table obey.
    pub fn limits(&self) -> SessionLimits {
        self.limits
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Ask one session to end (`DELETE /shell/sessions/{sid}`).
    /// `false` = no such session.
    pub fn kill(&self, id: Uuid) -> bool {
        let session = {
            let table = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            table.get(&id).cloned()
        };
        match session {
            Some(session) => {
                session.request_stop(ExitReason::Killed);
                true
            }
            None => false,
        }
    }

    /// Ask every session to end (node shutdown, ADR-130 §7.2). The sessions
    /// send `exit{reason:"node_shutdown"}` and kill their PTY on their own
    /// task; this call does not block.
    pub fn shutdown_all(&self) {
        let all: Vec<Arc<ShellSession>> = {
            let table = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            table.values().cloned().collect()
        };
        for session in all {
            session.request_stop(ExitReason::NodeShutdown);
        }
    }

    fn remove(&self, id: Uuid) {
        let mut table = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        table.remove(&id);
    }
}

/// RAII slot holder: dropping it frees the slot on every path.
pub struct SessionGuard {
    registry: SharedShellRegistry,
    session: Arc<ShellSession>,
}

impl std::ops::Deref for SessionGuard {
    type Target = ShellSession;
    fn deref(&self) -> &ShellSession {
        &self.session
    }
}

impl SessionGuard {
    pub fn arc(&self) -> Arc<ShellSession> {
        self.session.clone()
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.registry.remove(self.session.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drive a session future to completion from a sync test. The futures here
    /// all return immediately once their condition holds, so a current-thread
    /// runtime is enough.
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    fn meta() -> ShellMeta {
        ShellMeta {
            subject: Some("alice".into()),
            cols: 80,
            rows: 24,
        }
    }

    #[test]
    fn ceiling_is_enforced_and_a_dropped_guard_frees_the_slot() {
        let registry = Arc::new(ShellRegistry::new(1));
        let guard = registry.try_acquire(meta()).expect("first slot");
        assert_eq!(registry.len(), 1);
        // Second acquire at max=1 must be refused...
        assert!(registry.try_acquire(meta()).is_none());
        // ...and dropping the guard must release it, including on a panic
        // path (Drop is what runs there too).
        drop(guard);
        assert_eq!(registry.len(), 0);
        assert!(registry.try_acquire(meta()).is_some());
    }

    // ── the lifecycle state machine ────────────────────────────────

    #[test]
    fn a_new_session_starts_spawning() {
        let registry = Arc::new(ShellRegistry::new(1));
        let guard = registry.try_acquire(meta()).unwrap();
        assert_eq!(guard.state(), SessionState::Spawning);
        assert!(!guard.accepts_input(), "no input before the PTY is confirmed");
    }

    #[test]
    fn the_lifecycle_only_moves_forward_and_only_along_legal_edges() {
        let registry = Arc::new(ShellRegistry::new(1));
        let guard = registry.try_acquire(meta()).unwrap();

        assert!(guard.advance(SessionState::Ready));
        assert_eq!(guard.state(), SessionState::Ready);
        assert!(guard.accepts_input());

        // Ready cannot jump past the drain: skipping it would mean leaving
        // without ever sending `exit`.
        assert!(!guard.advance(SessionState::Closed));
        assert_eq!(guard.state(), SessionState::Ready);

        assert!(guard.begin_drain());
        assert!(!guard.accepts_input());
        assert!(guard.advance(SessionState::Closed));

        // Closed is terminal.
        assert!(!guard.begin_drain());
        assert!(!guard.advance(SessionState::Ready));
        assert_eq!(guard.state(), SessionState::Closed);
    }

    #[test]
    fn a_kill_during_spawning_is_remembered_not_lost() {
        let registry = Arc::new(ShellRegistry::new(1));
        let guard = registry.try_acquire(meta()).unwrap();
        let id = guard.id;

        // The owner kills before the PTY is even up.
        assert!(registry.kill(id));
        assert_eq!(guard.state(), SessionState::Draining);
        assert!(registry.sessions()[0].state == SessionState::Draining);

        // ...and the session task, arriving later, still learns the reason and
        // can drain again without an illegal-transition complaint.
        assert!(guard.begin_drain());
        let reason = block_on(guard.stopped());
        assert_eq!(reason, ExitReason::Killed);
    }

    #[test]
    fn draining_is_idempotent_so_two_writers_cannot_lie() {
        let registry = Arc::new(ShellRegistry::new(1));
        let guard = registry.try_acquire(meta()).unwrap();
        guard.advance(SessionState::Ready);

        // Both the kill path and the session task's teardown call this.
        assert!(guard.begin_drain());
        assert!(guard.begin_drain());
        assert_eq!(guard.state(), SessionState::Draining);
    }

    #[test]
    fn sessions_share_the_ceiling_but_not_their_state() {
        let registry = Arc::new(ShellRegistry::new(2));
        let a = registry.try_acquire(meta()).unwrap();
        let b = registry.try_acquire(meta()).unwrap();

        a.advance(SessionState::Ready);
        // Two clients on one node: killing one leaves the other exactly where
        // it was — no shared "ready" flag to fall over.
        assert!(registry.kill(a.id));
        assert_eq!(a.state(), SessionState::Draining);
        assert_eq!(b.state(), SessionState::Spawning);
        assert!(b.accepts_input() == false);

        // The ceiling counts a draining session until its guard drops: its PTY
        // is still alive, so the slot is still spent.
        assert!(registry.try_acquire(meta()).is_none());
        drop(a);
        assert!(registry.try_acquire(meta()).is_some());
    }

    #[test]
    fn shutdown_all_drains_every_session_on_the_machine() {
        let registry = Arc::new(ShellRegistry::new(4));
        let guards: Vec<_> = (0..3).map(|_| registry.try_acquire(meta()).unwrap()).collect();
        guards[0].advance(SessionState::Ready);

        registry.shutdown_all();

        for guard in &guards {
            assert_eq!(guard.state(), SessionState::Draining);
        }
        assert_eq!(block_on(guards[2].stopped()), ExitReason::NodeShutdown);
    }

    #[test]
    fn concurrent_advancers_converge_on_one_terminal_state() {
        use std::thread;
        let registry = Arc::new(ShellRegistry::new(1));
        let guard = Arc::new(registry.try_acquire(meta()).unwrap());
        guard.advance(SessionState::Ready);

        let mut handles = Vec::new();
        for _ in 0..8 {
            let session = guard.clone();
            handles.push(thread::spawn(move || {
                for _ in 0..100 {
                    session.begin_drain();
                    session.advance(SessionState::Closed);
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        // Whatever the interleaving, the state machine ends in Closed and never
        // ends up claiming to be live again.
        assert_eq!(guard.state(), SessionState::Closed);
        assert!(!guard.accepts_input());
    }

    #[test]
    fn disabled_registry_never_hands_out_a_slot() {
        let registry = ShellRegistry::disabled_shared();
        assert!(registry.try_acquire(meta()).is_none());
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn sessions_are_listed_oldest_first_with_their_own_ids() {
        let registry = Arc::new(ShellRegistry::new(4));
        let first = registry.try_acquire(meta()).unwrap();
        let second = registry.try_acquire(ShellMeta {
            subject: None,
            ..meta()
        })
        .unwrap();
        let views = registry.sessions();
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].session_id, first.id.to_string());
        assert_eq!(views[1].session_id, second.id.to_string());
        assert_eq!(views[0].subject.as_deref(), Some("alice"));
        assert_eq!(views[1].subject, None);
        assert_eq!((views[0].cols, views[0].rows), (80, 24));
    }

    #[tokio::test]
    async fn kill_reports_success_only_for_a_live_session() {
        let registry = Arc::new(ShellRegistry::new(4));
        let guard = registry.try_acquire(meta()).unwrap();
        let id = guard.id;
        assert!(registry.kill(id));
        assert_eq!(guard.stopped().await, ExitReason::Killed);
        assert!(!registry.kill(Uuid::new_v4()), "unknown id must not look killed");
        // The slot is still held until the task unwinds — killing is a
        // request, not a removal.
        assert_eq!(registry.len(), 1);
        drop(guard);
        assert_eq!(registry.len(), 0);
    }

    #[tokio::test]
    async fn shutdown_all_asks_every_session_to_stop() {
        let registry = Arc::new(ShellRegistry::new(4));
        let a = registry.try_acquire(meta()).unwrap();
        let b = registry.try_acquire(meta()).unwrap();
        registry.shutdown_all();
        assert_eq!(a.stopped().await, ExitReason::NodeShutdown);
        assert_eq!(b.stopped().await, ExitReason::NodeShutdown);
    }

    #[test]
    fn idle_time_ignores_the_direction_that_kept_talking() {
        let registry = Arc::new(ShellRegistry::new(1));
        let guard = registry.try_acquire(meta()).unwrap();
        // Fresh session: no bytes yet, so "idle" is measured from the start.
        assert!(guard.idle_for() < Duration::from_secs(1));
        // Output alone counts as activity (a long build is not idle).
        guard.touch_output(10);
        assert!(guard.idle_for() < Duration::from_secs(1));
        guard.touch_input(3);
        assert!(guard.idle_for() < Duration::from_secs(1));
        assert_eq!(guard.bytes(), (3, 10));
    }

    #[test]
    fn first_stop_reason_wins() {
        let registry = Arc::new(ShellRegistry::new(1));
        let guard = registry.try_acquire(meta()).unwrap();
        guard.request_stop(ExitReason::Killed);
        guard.request_stop(ExitReason::NodeShutdown);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        assert_eq!(rt.block_on(guard.stopped()), ExitReason::Killed);
    }
}