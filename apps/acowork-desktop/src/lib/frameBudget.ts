//! The commit budget: one UI update per frame, and never more than 60/s.
//!
//! A UI animation is acceptable at 30 fps and good at 60 fps; above 60 fps is
//! spent work nobody can see. The same ceiling governs EVERY UI refresh —
//! animation or not, and whatever drives it (a rAF loop, `pointermove`,
//! `wheel`, `scroll`, a timer, a store write). Anything a human triggers can
//! arrive hundreds of times per second: a 1000 Hz mouse fires ~1000
//! `pointermove` events/s, a trackpad ~120, and each one that lands in
//! `setState` is a React commit plus the garbage it allocates (a fresh object,
//! a fresh Map, fresh closures per commit) — memory pressure and, once the GC
//! runs, a jank the user feels without any visible cause.
//!
//! So a high-frequency source is not wired straight into `setState`. It is
//! wound through one of these coalescers: the latest arguments win, the commit
//! happens at most once per [`FRAME_BUDGET_HZ`] window. The render-health
//! probe's 30/s threshold (`lib/renderRateProbe.ts`) is the canary that this
//! rule exists to keep quiet.
//!
//! `requestAnimationFrame` alone is NOT the cap: a 144 Hz display fires it
//! 144 times a second, which is exactly the overshoot this module exists to
//! prevent. The gate is the wall clock; the frame is only how we get scheduled
//! without tearing (a write mid-frame paints the next one).

/** Hard ceiling for UI-driven commits per second. 60 fps is "excellent". */
export const FRAME_BUDGET_HZ = 60;

/** Minimum gap between two commits — one frame at the budget rate. */
export const MIN_FRAME_GAP_MS = 1000 / FRAME_BUDGET_HZ;

type Frame = number;

/** rAF where it exists; a timeout where it does not (jsdom, tests, workers). */
function nextFrame(fn: () => void): Frame {
  if (typeof requestAnimationFrame === "function") return requestAnimationFrame(fn);
  return setTimeout(fn, MIN_FRAME_GAP_MS) as unknown as Frame;
}

function cancelFrame(handle: Frame): void {
  if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(handle);
  else clearTimeout(handle as unknown as ReturnType<typeof setTimeout>);
}

export interface Coalesced<A extends unknown[]> {
  /** Record new arguments and ask for a flush. Repeat calls are free. */
  call: (...args: A) => void;
  /** Drop a pending flush (unmount). Safe to call at any time. */
  cancel: () => void;
}

/**
 * Wrap a state-writing callback so it runs at most `FRAME_BUDGET_HZ` times a
 * second, always with the LATEST arguments (the intermediate ones are dropped:
 * they describe positions nobody saw).
 *
 * The budget gate is deliberately checked at flush time, not at call time: a
 * burst of 200 events inside one frame collapses into a single commit, and a
 * source that keeps firing faster than the budget keeps sliding its pending
 * arguments forward instead of queueing them.
 */
export function createCoalesced<A extends unknown[]>(run: (...args: A) => void): Coalesced<A> {
  let handle: Frame | null = null;
  let lastRunAt = Number.NEGATIVE_INFINITY;
  let pending: A | null = null;

  const flush = () => {
    handle = null;
    const now = performance.now();
    if (now - lastRunAt < MIN_FRAME_GAP_MS) {
      // Too soon: keep the arguments and try again next frame.
      handle = nextFrame(flush);
      return;
    }
    const args = pending;
    pending = null;
    if (args === null) return;
    lastRunAt = now;
    run(...args);
  };

  return {
    call(...args: A) {
      pending = args;
      if (handle === null) handle = nextFrame(flush);
    },
    cancel() {
      if (handle !== null) cancelFrame(handle);
      handle = null;
      pending = null;
    },
  };
}
