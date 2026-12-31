// Temporary diagnostic probes for the "agent start → session content takes
// tens of seconds" report (2026-09-14). Logs to console only (devtools),
// never to disk. ponytail: diagnostic-only — delete after root cause found.

// The two probes below route through `log.warn` instead of `console.warn`:
// `log.warn` forwards to the Rust `fe_log` command (target "fe"), so a
// stall also lands in the desktop log FILE. That matters in the field,
// where no devtools exist — a silent console warning is invisible there.
// Both events are rare (a stall >2s, a long task ≥250ms) and already
// rate-limited, so the extra log IO is not a hot path.

import { log } from "./logger";
import { getRenderHealth, publishRenderHealth } from "./renderHealth";

/** Long-task floor in ms. 100ms produced huge false-positive floods from
 *  normal React 18 reconcile + lazy image/icon decode on the Harness tab
 *  (every model row spawns a remote SVG fetch + decode). 250ms keeps the
 *  signal for real stalls while letting the noise pass silently. */
const LONG_TASK_THRESHOLD_MS = 250;

/** Sliding window during which at most one long-task line is emitted.
 *  Prevents a single reconcile storm (root cause: duplicate React keys)
 *  from spamming hundreds of lines before it gets fixed. */
const LONG_TASK_DEDUPE_WINDOW_MS = 2000;

/**
 * 1s heartbeat; warns when the main thread stalls (gap between two ticks
 * exceeds 2s). Normal operation prints nothing. A stall surfaces as one
 * "blocked ~Nms" line — N is the exact stall duration.
 */
export function installMainThreadProbe(tag = "mt-probe"): void {
  let last = performance.now();
  setInterval(() => {
    const now = performance.now();
    const gap = now - last;
    last = now;
    if (gap > 2000) {
      log.warn(
        `[${tag}] main-thread blocked ~${Math.round(gap)}ms ` +
          `(tick ${new Date().toISOString()})`,
      );
    }
  }, 1000);
}

/** Report long tasks (≥250ms) — pinpoints which boot phase stalls.
 *  ponytail: per-tick only the first qualifying entry is emitted; the
 *  rest within `LONG_TASK_DEDUPE_WINDOW_MS` are dropped to keep the
 *  console readable during reconcile storms. Upgrade path: ship a
 *  real sampler (e.g. flamegraph export to Rust debug_log) once a
 *  real stall needs root-causing — this probe is just a canary. */
export function installLongTaskObserver(): void {
  if (typeof PerformanceObserver === "undefined") return;
  try {
    let lastEmittedAt = 0;
    const po = new PerformanceObserver((list) => {
      const entries = list.getEntries();
      const longEntries = entries.filter(
        (e) => e.duration > LONG_TASK_THRESHOLD_MS,
      );
      // Count EVERY long task, not only the ones that pass the log dedupe —
      // the title-bar capsule shows the count, the log line stays
      // rate-limited. The count lives in the snapshot (not in a local
      // counter) so turning the monitor off and on again cannot resurrect
      // the numbers of a previous session.
      if (longEntries.length > 0) {
        const health = getRenderHealth();
        if (health.enabled) {
          publishRenderHealth({
            longTasks: health.longTasks + longEntries.length,
            lastLongTaskMs: Math.round(
              Math.max(...longEntries.map((e) => e.duration)),
            ),
          });
        }
      }
      const now = performance.now();
      if (now - lastEmittedAt < LONG_TASK_DEDUPE_WINDOW_MS) return;
      const first = longEntries[0];
      if (!first) return;
      lastEmittedAt = now;
      log.warn(
        `[longtask] ${Math.round(first.duration)}ms ` +
          `start=${Math.round(first.startTime)}ms ` +
          `(${entries.length} task(s) this batch)`,
      );
    });
    po.observe({ entryTypes: ["longtask"] });
  } catch {
    // PerformanceObserver unsupported — probe is best-effort.
  }
}

/** Slow-request floor in ms. A healthy Gateway call is ~130ms even through the
 *  relay (measured 2026-12-26), so 800ms is real trouble worth a log line. */
const SLOW_REQUEST_THRESHOLD_MS = 800;

/**
 * Report resource loads that took longer than {@link SLOW_REQUEST_THRESHOLD_MS}
 * — the "opening a project took 5s+" hunt.
 *
 * The Gateway answers on another origin (relay / LAN IP), and without a
 * `Timing-Allow-Origin` response header the browser hides every phase
 * timestamp on a cross-origin entry: only `duration` survives. So this line
 * carries the total and nothing else; `authFetch` logs the TTFB half, and
 * absence of that half is the answer (the time went into the body transfer).
 *
 * ponytail: total-only because the Gateway sends no Timing-Allow-Origin.
 * Upgrade path: add that header (one line in the CORS layer) and this line
 * gains the full DNS/connect/TTFB/transfer split.
 */
export function installSlowRequestObserver(): void {
  if (typeof PerformanceObserver === "undefined") return;
  try {
    const po = new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        if (entry.duration < SLOW_REQUEST_THRESHOLD_MS) continue;
        // Dev only: the Vite dev server hands out monaco's CSS module by module,
        // so one cold transform queues a few dozen 1.8s entries that say nothing
        // about the app. The Gateway is another origin, so nothing of value is
        // dropped (authFetch logs its TTFB half anyway).
        if (import.meta.env.DEV && entry.name.startsWith(location.origin)) continue;
        log.warn(
          `[slow-request] total=${Math.round(entry.duration)}ms ${entry.name}`,
        );
      }
    });
    po.observe({ type: "resource", buffered: false });
  } catch {
    // PerformanceObserver unsupported — probe is best-effort.
  }
}
