// ponytail: diagnostic — the render-health snapshot.
//
// One place that holds "is the UI rendering abnormally often?", so the
// title bar can show a short verdict without the user digging through log
// files.
//
// Producers:
//   - lib/renderRateProbe.ts  → commit rate + worst commit duration
//   - lib/mainThreadProbe.ts  → long tasks (≥250ms) and main-thread stalls
//
// Consumers:
//   - components/layout/RenderHealthCapsule.tsx (the title-bar pill)
//   - components/settings/RenderHealthRow.tsx (the on/off switch)
//   - anyone else that wants the numbers without a re-render cycle.
//
// The snapshot object identity is preserved when nothing changed: a store
// write whose content equals what subscribers already hold must not produce
// a new object (see docs/plan/zh/chat-transcript-render-perf-plan.md).

/** Where the on/off switch state is remembered across restarts. */
const STORAGE_KEY = "acowork-render-health-enabled";

export type RenderHealthSnapshot = {
  /** Whether the user turned the render-health monitor on. */
  enabled: boolean;
  /** Commits per second in the last completed 1s window. */
  commitsPerSec: number;
  /** Slowest single commit in the last window (ms). */
  worstCommitMs: number;
  /** True when the last windows stayed above the commit-rate threshold. */
  storm: boolean;
  /** How many storm-seconds (hot windows) were seen since the monitor was
   *  turned on. A sustained storm increments it once per second. */
  stormWindows: number;
  /** Epoch ms of the last storm, or null. */
  lastStormAt: number | null;
  /** Long tasks (≥250ms) seen since the monitor was turned on. */
  longTasks: number;
  /** Duration of the most recent long task (ms), or null. */
  lastLongTaskMs: number | null;
};

const INITIAL: RenderHealthSnapshot = {
  enabled: false,
  commitsPerSec: 0,
  worstCommitMs: 0,
  storm: false,
  stormWindows: 0,
  lastStormAt: null,
  longTasks: 0,
  lastLongTaskMs: null,
};

let snapshot: RenderHealthSnapshot = INITIAL;
const listeners = new Set<() => void>();

/** Current snapshot. Stable reference until something actually changes. */
export function getRenderHealth(): RenderHealthSnapshot {
  return snapshot;
}

/** Subscribe to snapshot changes. Returns the unsubscribe function. */
export function subscribeRenderHealth(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * Merge a patch into the snapshot and notify subscribers.
 *
 * A patch that changes nothing is dropped — the snapshot keeps its object
 * identity, so a subscriber that re-reads it does not re-render.
 */
export function publishRenderHealth(patch: Partial<RenderHealthSnapshot>): void {
  const next = { ...snapshot, ...patch };
  let changed = false;
  for (const key of Object.keys(next) as (keyof RenderHealthSnapshot)[]) {
    if (next[key] !== snapshot[key]) {
      changed = true;
      break;
    }
  }
  if (!changed) return;
  snapshot = next;
  for (const listener of listeners) listener();
}

/** Remember the switch state so the monitor comes back on the next launch. */
export function persistRenderHealthEnabled(enabled: boolean): void {
  try {
    localStorage.setItem(STORAGE_KEY, enabled ? "1" : "0");
  } catch {
    // localStorage unavailable — the monitor still works for this session.
  }
}

/** The switch state remembered from the previous session. */
export function isRenderHealthEnabled(): boolean {
  try {
    return localStorage.getItem(STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

/** Reset the snapshot — test helper only. */
export function resetRenderHealth(): void {
  snapshot = INITIAL;
  listeners.clear();
}
