/**
 * Reclaim React 19's per-render `performance.measure` entries (development only).
 *
 * React's development build emits one measure per component render ("React
 * performance tracks": `performance.measure("\u200b" + name, …)`), and the dev
 * bundle never clears them — `clearMeasures` does not appear in
 * `react-dom`'s dev entry at all. The entries stay in the renderer's
 * performance timeline, and each one pins the render it describes: measured on
 * this app at ~550 entries/s while the window is completely idle, ~0.7–1 KB of
 * renderer memory per entry, i.e. ~40 MB/min of private bytes that never come
 * back. Over hours that is what pushed the WebView2 renderer into its OOM kill
 * (crash dumps: 3.8–20.6 GB committed private, `SubCode=0xE0000008`).
 *
 * Nothing in this app reads measures back, so dropping them periodically loses
 * no diagnostic; it bounds retention at one interval's worth of entries (10 s
 * ≈ 5 MB at the measured rate).
 *
 * Development only by construction: the production `react-dom` build emits no
 * component measures, so the single call site in `main.tsx` sits behind
 * `import.meta.env.DEV` and is dropped from release bundles.
 */

/** 10 s bounds the timeline at ~5 MB at the measured ~550 entries/s. */
export const PERF_MEASURE_GC_INTERVAL_MS = 10_000;

let disposer: (() => void) | null = null;

/**
 * Start dropping accumulated measures every `intervalMs`. Idempotent: a second
 * call returns the disposer of the interval already running, so a hot reload
 * or a double import cannot stack timers. Returns the disposer.
 */
export function installPerfMeasureGc(
  intervalMs: number = PERF_MEASURE_GC_INTERVAL_MS,
): () => void {
  if (disposer) return disposer;
  // A host without the Performance API (or an old engine) simply keeps the
  // behaviour it had before this module existed.
  if (typeof performance === "undefined" || typeof performance.clearMeasures !== "function") {
    return () => {};
  }

  const tick = (): void => {
    performance.clearMeasures();
  };
  const timer = setInterval(tick, intervalMs);

  disposer = () => {
    clearInterval(timer);
    disposer = null;
  };
  return disposer;
}