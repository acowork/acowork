/**
 * "Click → visible prompt" timeline for one shell attempt (ADR-130 §7.3).
 *
 * The report this serves is "the first shell after a restart shows nothing for
 * half a minute; closing and reopening works". Every party that could account
 * for that half minute sees only its own slice and is healthy inside it: the
 * node logs the PTY it opened, the gateway logs the upgrade it accepted, the
 * pane logs the grid it fitted. The missing quantity is the interval *between*
 * the slices, and the only party present at every step is the client — so the
 * client is the only place it can be measured.
 *
 * An attempt therefore records exactly three things:
 *
 *  - the connect stages, each stamped once in ms after the attempt began
 *    (`token` → `socket` → `ready` → `firstByte`) — a stage that never came
 *    is as informative as one that did, so the report names the missing ones;
 *  - every terminal pane instance that mounted during the attempt, with the
 *    bytes delivered to *that* instance and whether it was already disposed.
 *    A reconnect remounts the emulator (ADR-130 §7.3 resets the scrollback),
 *    so "the dead pane was handed the prompt and the live one got nothing" is
 *    a real state — and it looks exactly like "no output" on screen;
 *  - nothing else. No bytes are held, nothing reads an attempt back.
 *
 * Presence ("is any pane rendering this node at all?") is a different question
 * with a different owner: `lib/shellPanes.ts`.
 */
import { log } from "./logger";

/** The connect stages, in the order a healthy attempt passes them. */
export const SHELL_OPEN_STAGES = ["token", "socket", "ready", "firstByte"] as const;
export type ShellOpenStage = (typeof SHELL_OPEN_STAGES)[number];

/** When an attempt is reported, once, measured from its start. */
const ATTEMPT_REPORT_MS = 5_000;

/** Second look at an attempt that had not finished at `ATTEMPT_REPORT_MS`. */
const LATE_REPORT_MS = 15_000;

/** A first byte later than this is the phenomenon, not a slow machine. */
const SLOW_FIRST_BYTE_MS = 3_000;

/** One mounted emulator, and what actually reached it. */
export interface ShellPaneInstance {
  readonly nodeId: string;
  readonly attemptId: number;
  readonly paneId: number;
  /** Bytes handed to this instance's emulator. */
  received: number;
  /**
   * The subset of `received` that arrived after disposal. Always 0 unless
   * something writes to a dead emulator, which throws inside xterm.
   */
  bytesAfterDispose: number;
  disposed: boolean;
}

interface Attempt {
  id: number;
  nodeId: string;
  startedAt: number;
  /** Stage → ms after `startedAt`. First stamp wins. */
  stages: Map<ShellOpenStage, number>;
  panes: ShellPaneInstance[];
  /** Last session status seen at a stage, since the timeline cannot read the store. */
  lastStatus: string | null;
  /**
   * 1 for the first *connect* of this page load, null for an attempt that only
   * exists because a pane mounted with no connect in flight (a restored tab, a
   * remount). A pane-only attempt has no stages by definition, so its missing
   * ones are not evidence of anything.
   */
  timedSeq: number | null;
  paneOnly: boolean;
  /** Emitted for the last time and dropped from the registry. */
  closed: boolean;
  timer: ReturnType<typeof setTimeout> | null;
}

const attempts = new Map<string, Attempt>();
let attemptSeq = 0;
let timedSeq = 0;
let paneSeq = 0;

function now(): number {
  return typeof performance !== "undefined" ? performance.now() : Date.now();
}

function visibility(): string | null {
  return typeof document === "undefined" ? null : document.visibilityState;
}

/**
 * A connect is about to start for this node: `openShell` past its idempotency
 * check, or a reconnect. Returns the attempt id, so a caller can correlate its
 * own log lines with the summary.
 */
export function beginShellAttempt(nodeId: string): number {
  return startAttempt(nodeId, false).id;
}

function startAttempt(nodeId: string, paneOnly: boolean): Attempt {
  const previous = attempts.get(nodeId);
  // A close/reopen inside the reporting window: report the abandoned attempt
  // with what it had, rather than letting a newer one overwrite it unseen.
  if (previous && !previous.closed) report(previous, "superseded");

  attemptSeq += 1;
  if (!paneOnly) timedSeq += 1;
  const attempt: Attempt = {
    id: attemptSeq,
    nodeId,
    startedAt: now(),
    stages: new Map(),
    panes: [],
    lastStatus: null,
    timedSeq: paneOnly ? null : timedSeq,
    paneOnly,
    closed: false,
    timer: null,
  };
  attempts.set(nodeId, attempt);
  attempt.timer = setTimeout(() => report(attempt, "settled"), ATTEMPT_REPORT_MS);
  return attempt;
}

/** Stamp a stage of the attempt in flight, if there is one. */
export function noteShellStage(
  nodeId: string,
  stage: ShellOpenStage,
  sessionStatus?: string,
): void {
  const attempt = attempts.get(nodeId);
  if (!attempt || attempt.closed) return;
  if (sessionStatus !== undefined) attempt.lastStatus = sessionStatus;
  if (attempt.stages.has(stage)) return;
  attempt.stages.set(stage, Math.round(now() - attempt.startedAt));
}

/** Register a mounted emulator against the attempt that is opening its node. */
export function beginShellPaneInstance(nodeId: string): ShellPaneInstance {
  // A pane can mount before any connect started (a restored tab, or the second
  // half of a remount): give it its own attempt rather than dropping it.
  const owner = attempts.get(nodeId) ?? startAttempt(nodeId, true);
  paneSeq += 1;
  const instance: ShellPaneInstance = {
    nodeId,
    attemptId: owner.id,
    paneId: paneSeq,
    received: 0,
    bytesAfterDispose: 0,
    disposed: false,
  };
  owner.panes.push(instance);
  return instance;
}

/** Record bytes handed to this instance's emulator. */
export function noteShellPaneBytes(instance: ShellPaneInstance, byteLength: number): void {
  if (byteLength <= 0) return;
  instance.received += byteLength;
  if (instance.disposed) instance.bytesAfterDispose += byteLength;
}

/** The pane's cleanup: later bytes for this instance are a defect. */
export function disposeShellPaneInstance(instance: ShellPaneInstance): void {
  instance.disposed = true;
}

function emit(attempt: Attempt, why: string): void {
  const stages: Partial<Record<ShellOpenStage, number>> = {};
  for (const [stage, at] of attempt.stages) stages[stage] = at;
  const missing = SHELL_OPEN_STAGES.filter((stage) => !attempt.stages.has(stage));
  const firstByte = attempt.stages.get("firstByte") ?? null;
  const livePanes = attempt.panes.filter((pane) => !pane.disposed);
  const deadPaneTookTheBytes = attempt.panes.some(
    (pane) => pane.disposed && pane.received > 0,
  );
  const livePaneGotNothing =
    livePanes.length > 0 && livePanes.every((pane) => pane.received === 0);

  const anomalous =
    (!attempt.paneOnly && missing.length > 0) ||
    (firstByte !== null && firstByte > SLOW_FIRST_BYTE_MS) ||
    attempt.panes.some((pane) => pane.bytesAfterDispose > 0) ||
    (deadPaneTookTheBytes && livePaneGotNothing);

  const payload = {
    why,
    nodeId: attempt.nodeId,
    attempt: attempt.id,
    stages,
    missing,
    sessionStatus: attempt.lastStatus,
    panes: attempt.panes.map((pane) => ({
      paneId: pane.paneId,
      received: pane.received,
      afterDispose: pane.bytesAfterDispose,
      disposed: pane.disposed,
    })),
    visibility: visibility(),
  };

  // The first *connect* of a page load is the reported scenario ("first shell
  // after a restart"), so it always speaks; a healthy later one does not.
  if (anomalous || attempt.timedSeq === 1) log.warn("[shell] open timeline", payload);
  else log.debug("[shell] open timeline", payload);
}

/**
 * Emit the attempt once — twice when it is still in flight at `SETTLED` time,
 * because the interesting failure is the one that has not finished: a first
 * line at 5 s says "nothing has happened yet", and the second at 20 s carries
 * the stage stamps that say *where* the wait went, which a single early line
 * would have discarded with the attempt.
 */
function report(attempt: Attempt, why: string): void {
  if (attempt.closed) return;
  clearTimer(attempt);
  emit(attempt, why);

  const stillInFlight =
    !attempt.paneOnly && SHELL_OPEN_STAGES.some((stage) => !attempt.stages.has(stage));
  if (stillInFlight && why !== "late" && why !== "superseded") {
    attempt.timer = setTimeout(() => report(attempt, "late"), LATE_REPORT_MS);
    return;
  }
  attempt.closed = true;
  if (attempts.get(attempt.nodeId) === attempt) attempts.delete(attempt.nodeId);
}

function clearTimer(attempt: Attempt): void {
  if (attempt.timer === null) return;
  clearTimeout(attempt.timer);
  attempt.timer = null;
}

/** Test hook: forget every attempt and its timer. */
export function __resetShellDiagnosticsForTests(): void {
  for (const attempt of attempts.values()) clearTimer(attempt);
  attempts.clear();
  attemptSeq = 0;
  timedSeq = 0;
  paneSeq = 0;
}