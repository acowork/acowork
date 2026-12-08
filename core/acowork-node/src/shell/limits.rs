//! Every limit of the interactive shell channel, in one place (ADR-130 §5.6).
//!
//! The design's rule is "no scattered magic numbers": each ceiling below is
//! the only copy of its value, and the two that must agree with something
//! outside this crate are pinned by assertions here rather than by a comment
//! somebody can forget.

use std::time::Duration;

// ── concurrency ─────────────────────────────────────────────────────

/// Concurrent shell sessions on one machine.
///
/// This is a **server-side safety ceiling**, not a product feature: the
/// Desktop opens at most one session per node. It exists so four windows
/// (or four people sharing an owner account) cannot turn one machine into a
/// process farm.
pub const MAX_SESSIONS_PER_NODE: usize = 4;

// ── timeouts ────────────────────────────────────────────────────────

/// Reclaimed when there is no traffic in **either** direction — a long build
/// that keeps printing is not idle.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Hard ceiling, so a forgotten window cannot hold a machine slot forever.
pub const MAX_LIFETIME: Duration = Duration::from_secs(8 * 60 * 60);

/// How often the idle/lifetime watchdog re-evaluates. Coarse on purpose:
/// the granularity of a 20-minute timeout does not need a second.
pub const TIMEOUT_TICK: Duration = Duration::from_secs(10);

/// WS keepalive. The node drives it (a browser cannot send WS ping frames,
/// and a background tab throttles timers), which is what keeps the relay's
/// idle pipe alive during a silent session.
pub const PING_INTERVAL: Duration = Duration::from_secs(20);

/// A pong that does not arrive within this window means the other end is
/// gone even though its socket still looks open (half-open connection).
pub const PONG_TIMEOUT: Duration = Duration::from_secs(10);

/// How often the session loop asks the OS whether the shell child is still
/// alive. This is the *authority* on "the shell exited": the PTY read half
/// reports EOF on Unix but not on Windows, where the ConPTY output pipe stays
/// open after the child is gone. 250 ms is far below human perception for a
/// terminal closing, and four sessions cost four wakeups a tick.
pub const CHILD_POLL: Duration = Duration::from_millis(250);

/// How long a freshly created shell may stay **unexecuted** before the spawn
/// counts as failed and is retried.
///
/// `CreateProcess` returning is not evidence that the shell started. Measured
/// on a Windows node (2026-12-08): a session was announced `ready`, the console
/// emitted its opening `ESC[6n`, and the child then sat for eight minutes with
/// **one thread, 0 ms of CPU and only ntdll/kernel32/kernelbase mapped** — the
/// loader stopped before any user code ran, so no prompt, no echo, no error;
/// the client showed a blank terminal forever. CPU time is the only thing that
/// separates "created" from "started", and two seconds is far longer than the
/// loader needs on a cold machine while staying far below the client's own
/// 20 s connect deadline.
pub const STARTUP_LIVENESS: Duration = Duration::from_secs(2);

/// Poll granularity inside the startup gate. Small enough that a healthy child
/// opens the gate almost immediately (it burns CPU within milliseconds).
pub const STARTUP_POLL: Duration = Duration::from_millis(50);

/// Spawn attempts per session. A wedged `CreateProcess` is a lottery — the same
/// node spawns the same shell successfully seconds later — so one retry turns
/// "restart the app and hope" into "the node tried twice".
pub const SPAWN_ATTEMPTS: u32 = 2;

/// Ceiling on a single `sink.send` — output, control frames, close.
///
/// A stalled peer (relay blackhole, laptop asleep, a proxy that stopped
/// reading) turns `send` into an await that never returns, and the select loop
/// is *inside* that await: the heartbeat arm stops ticking, so the node's own
/// half-open detection stops working at exactly the moment it is needed. A send
/// that cannot complete inside this window is treated as a dead client, which
/// releases the registry slot and, with it, the PTY.
///
/// The value is above the whole keepalive budget (`PING_INTERVAL +
/// PONG_TIMEOUT`) on purpose: a slow-but-alive client must never be mistaken
/// for a dead one, while a dead one is noticed inside the same order of time.
pub const SEND_TIMEOUT: Duration = Duration::from_secs(35);

/// Bounded shutdown: how long a session gets to emit `exit` and its close
/// frame before the socket is dropped anyway.
pub const CLOSE_GRACE: Duration = Duration::from_secs(3);

/// How long `shutdown_all()` waits for sessions to unwind during node
/// shutdown. Best effort — a stuck PTY must not delay the node's exit.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

// ── injectable timeouts ─────────────────────────────────────────────

/// The three timeouts a session obeys, bundled so a test can compress them.
///
/// Production always uses [`Default`] (the constants above). The struct exists
/// because "the idle timeout works" is otherwise only provable by waiting 20
/// minutes: the fake-clock alternative would mean threading `tokio::time::pause`
/// through a live PTY, and a configurable value is both simpler and closer to
/// what operations will eventually want anyway (ADR-130 R7).
#[derive(Debug, Clone, Copy)]
pub struct SessionLimits {
    pub idle: Duration,
    pub max_lifetime: Duration,
    /// How often the watchdog re-evaluates. A compressed test sets it to a
    /// fraction of `idle`, or it would still wait `TIMEOUT_TICK`.
    pub watchdog_tick: Duration,
    /// The startup gate: how long a created-but-unexecuted child may stay
    /// silent before the spawn is retried (see [`STARTUP_LIVENESS`]).
    pub startup_liveness: Duration,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            idle: IDLE_TIMEOUT,
            max_lifetime: MAX_LIFETIME,
            watchdog_tick: TIMEOUT_TICK,
            startup_liveness: STARTUP_LIVENESS,
        }
    }
}

// ── flow control ────────────────────────────────────────────────────

/// One PTY read = one WS binary frame.
pub const READ_CHUNK: usize = 8 * 1024;

/// Depth of each per-session channel (reader→WS, WS→writer). Bounded means
/// the whole chain has a memory ceiling — `yes` pushes back instead of
/// growing a queue.
pub const OUTPUT_QUEUE_DEPTH: usize = 32;

/// Per-frame ceiling in both directions. Must match the Gateway bridge's
/// `MAX_FRAME_BYTES`: whichever side sees it first closes with 1009.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;

// ── terminal geometry ───────────────────────────────────────────────

pub const DEFAULT_COLS: u16 = 80;
pub const DEFAULT_ROWS: u16 = 24;
/// Wider than any sane monitor; narrower than unusable.
pub const COLS_RANGE: (u16, u16) = (20, 500);
pub const ROWS_RANGE: (u16, u16) = (5, 200);

// ── cross-crate invariant ───────────────────────────────────────────

/// `PIPE_IDLE_TIMEOUT` in `acowork_core::relay` (design doc 24): the relay
/// drops a tunnel stream after 60 s with no bytes in either direction.
const PIPE_IDLE_TIMEOUT_SECS: u64 = 60;

/// Two ping intervals plus one pong window must fit inside the relay's idle
/// timeout, or a quiet shell session over the relay is silently torn down
/// (it presents as "random disconnects" and is painful to diagnose).
///
/// Compile-time, because a runtime test would only catch it on a machine
/// that happens to run the relay path.
const _: () = assert!(
    2 * PING_INTERVAL.as_secs() + PONG_TIMEOUT.as_secs() < PIPE_IDLE_TIMEOUT_SECS,
    "WS keepalive must be well inside the relay's 60 s pipe idle timeout"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keepalive_fits_inside_the_relay_idle_timeout() {
        assert!(
            PING_INTERVAL + PING_INTERVAL + PONG_TIMEOUT
                < Duration::from_secs(PIPE_IDLE_TIMEOUT_SECS)
        );
    }

    #[test]
    fn a_send_timeout_outlives_the_keepalive_budget() {
        // Otherwise a merely slow client is declared dead before the protocol's
        // own pong window has even elapsed.
        assert!(SEND_TIMEOUT > PING_INTERVAL + PONG_TIMEOUT);
        // ...and it must not outlive the relay pipe idle timeout, or a stalled
        // send would keep a slot hostage past the point the tunnel is gone.
        assert!(SEND_TIMEOUT < Duration::from_secs(PIPE_IDLE_TIMEOUT_SECS));
    }

    #[test]
    fn the_startup_gate_cannot_outlast_the_client_connect_deadline() {
        // The Desktop gives one shell open 20 s (`shellStore.connectShell`).
        // If both attempts could wedge for longer, the user would see the
        // client's generic timeout instead of the real reason — the whole
        // point of reporting a wedged spawn is that it arrives first.
        assert!(STARTUP_LIVENESS * SPAWN_ATTEMPTS < Duration::from_secs(20));
        assert!(
            STARTUP_LIVENESS > STARTUP_POLL,
            "the deadline must outlast at least one poll, or no child is ever judged"
        );
    }

    #[test]
    fn idle_timeout_is_below_the_hard_cap() {
        assert!(IDLE_TIMEOUT < MAX_LIFETIME);
    }

    #[test]
    fn frame_ceiling_matches_the_read_chunk_headroom() {
        // One read must fit in one frame; otherwise a chunk would have to be
        // split, and the queue depth would no longer bound the memory.
        const _: () = assert!(READ_CHUNK <= MAX_FRAME_BYTES);
    }
}