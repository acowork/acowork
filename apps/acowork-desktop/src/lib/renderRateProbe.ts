// ponytail: diagnostic — a render-rate canary.
//
// Question this answers: "is the app re-rendering abnormally often?".
//
// Mechanism: one counter incremented by the root <React.Profiler onRender>
// (one increment per React commit — nothing per row, per component or per
// pixel) plus one 1-second timer that turns the counter into a rate and
// compares it with a threshold.
//
// Threshold rationale: a normally used app commits a few times per second
// (typing, streaming, hover, store updates). 30/s sits well above that and
// far below a render storm — the doorbell path in chatSessionStore can
// commit hundreds of times per second — so it separates the two without
// producing noise.
//
// Where to see it:
//   - WebView console (devtools) — always.
//   - The desktop log FILE — `log.warn` forwards to the Rust `fe_log`
//     command (target "fe"), so the anomaly also lands on disk for the
//     field, where no devtools exist.
//
// Note: in DEV, React.StrictMode double-invokes render functions, so the
// reported worst-commit duration is roughly doubled there. The commit
// RATE is unaffected (one commit, one onRender call).

import { log } from "./logger";

/** Commits per second above which the app counts as render-hot. */
const RENDER_RATE_THRESHOLD = 30;

/** Minimum gap between two warnings — a storm must not flood the log. */
const WARN_INTERVAL_MS = 10_000;

let commits = 0;
let worstDuration = 0;
// -Infinity, not 0: `performance.now()` starts near zero, so a plain 0
// would suppress the FIRST warning for the first 10 seconds of app life.
let lastWarnAt = Number.NEGATIVE_INFINITY;

/**
 * Root Profiler callback. Signature per React:
 * (id, phase, actualDuration, baseDuration, startTime, commitTime).
 * `actualDuration` is the time spent rendering the profiled subtree — for
 * the root Profiler that is the whole tree, i.e. the real render cost.
 */
export function noteCommit(
  _id: string,
  _phase: string,
  actualDuration: number,
): void {
  commits += 1;
  if (actualDuration > worstDuration) worstDuration = actualDuration;
}

/** Rolling 1s window: warn when the commit rate exceeds the threshold. */
export function installRenderRateProbe(): void {
  let windowStart = performance.now();
  setInterval(() => {
    const now = performance.now();
    const secs = (now - windowStart) / 1000;
    const rate = commits / secs;
    const worst = worstDuration;
    commits = 0;
    worstDuration = 0;
    windowStart = now;
    if (rate <= RENDER_RATE_THRESHOLD) return;
    if (now - lastWarnAt < WARN_INTERVAL_MS) return;
    lastWarnAt = now;
    log.warn(
      `[render] ${Math.round(rate)} commits/s over ${secs.toFixed(1)}s, ` +
        `worst commit ${Math.round(worst)}ms ` +
        `(threshold ${RENDER_RATE_THRESHOLD}/s)`,
    );
  }, 1000);
}
