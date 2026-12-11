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
// Hysteresis: a storm is only reported after TWO consecutive hot windows.
// A one-off spike (opening a dialog mounts a whole subtree, switching a
// settings tab remounts it) is not a storm, and one window of evidence
// would say it was.
//
// Scope: DEBUG BUILDS ONLY. The switch, the capsule and the probe are
// installed behind `import.meta.env.DEV`, which Vite replaces with a
// constant at build time — a release bundle carries none of them.
//
// Where to see it:
//   - The title-bar capsule (short verdict, with the numbers in a tooltip).
//   - WebView console (devtools).
//   - The desktop log FILE — `log.warn` forwards to the Rust `fe_log`
//     command (target "fe"), so the anomaly also lands on disk.
//
// Note: in DEV, React.StrictMode double-invokes render functions, so the
// reported worst-commit duration is roughly doubled there. The commit
// RATE is unaffected (one commit, one onRender call).

import { log } from "./logger";
import {
  isRenderHealthEnabled,
  persistRenderHealthEnabled,
  publishRenderHealth,
} from "./renderHealth";

/** Commits per second above which the app counts as render-hot. */
export const RENDER_RATE_THRESHOLD = 30;

/** Minimum gap between two warnings — a storm must not flood the log. */
const WARN_INTERVAL_MS = 10_000;

/** Consecutive hot windows required before a storm is reported. */
const STORM_WINDOWS = 2;

let commits = 0;
let worstDuration = 0;
let stormWindows = 0;
let hotWindows = 0;
let timer: ReturnType<typeof setInterval> | null = null;
let windowStart = performance.now();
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

/** Rolling 1s window: turn the commit counter into a rate and judge it. */
function runWindow(): void {
  const now = performance.now();
  const secs = (now - windowStart) / 1000;
  const rate = commits / secs;
  const worst = worstDuration;
  commits = 0;
  worstDuration = 0;
  windowStart = now;

  const hot = rate > RENDER_RATE_THRESHOLD;
  hotWindows = hot ? hotWindows + 1 : 0;
  const storm = hotWindows >= STORM_WINDOWS;
  if (storm) stormWindows += 1;
  publishRenderHealth({
    commitsPerSec: Math.round(rate),
    worstCommitMs: Math.round(worst),
    storm,
    stormWindows,
    // Only a storm moves the timestamp — a normal window must not clear
    // the time of the last storm ("when did it last happen?").
    ...(storm ? { lastStormAt: Date.now() } : {}),
  });

  if (!storm) return;
  if (now - lastWarnAt < WARN_INTERVAL_MS) return;
  lastWarnAt = now;
  log.warn(
    `[render] ${Math.round(rate)} commits/s over ${secs.toFixed(1)}s, ` +
      `worst commit ${Math.round(worst)}ms ` +
      `(threshold ${RENDER_RATE_THRESHOLD}/s)`,
  );
}

/** Turn the monitor on: start the 1s window and remember the choice. */
export function enableRenderHealth(): void {
  persistRenderHealthEnabled(true);
  publishRenderHealth({ enabled: true });
  if (timer !== null) return;
  commits = 0;
  worstDuration = 0;
  hotWindows = 0;
  windowStart = performance.now();
  timer = setInterval(runWindow, 1000);
}

/** Turn the monitor off: stop the window and forget the measurements. */
export function disableRenderHealth(): void {
  persistRenderHealthEnabled(false);
  publishRenderHealth({
    enabled: false,
    commitsPerSec: 0,
    worstCommitMs: 0,
    storm: false,
    stormWindows: 0,
    lastStormAt: null,
    longTasks: 0,
    lastLongTaskMs: null,
  });
  if (timer === null) return;
  clearInterval(timer);
  timer = null;
  commits = 0;
  worstDuration = 0;
  hotWindows = 0;
}

/**
 * Boot hook: start the monitor if the user left it on last time.
 * Called once from main.tsx (debug builds only).
 */
export function initRenderHealth(): void {
  if (isRenderHealthEnabled()) enableRenderHealth();
  else publishRenderHealth({ enabled: false });
}
