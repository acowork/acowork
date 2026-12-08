/**
 * The shell open timeline (ADR-130 §7.3).
 *
 * The cases here are the ones the field report needs answered, not the ones
 * that are easy to construct: which stage a slow open spent its time in, and
 * whether the emulator that received the prompt is the one still on screen.
 * Timing is driven with fake timers only where the report itself is scheduled,
 * so the assertions stay about *facts reported*, never about elapsed ms.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./logger", () => ({
  log: { debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn(), trace: vi.fn() },
  setLevel: vi.fn(),
  getLevel: vi.fn(),
}));

import { log } from "./logger";
import {
  __resetShellDiagnosticsForTests,
  beginShellAttempt,
  beginShellPaneInstance,
  disposeShellPaneInstance,
  noteShellPaneBytes,
  noteShellStage,
} from "./shellDiagnostics";

const warn = vi.mocked(log.warn);
const debug = vi.mocked(log.debug);

/** The payload of the one timeline line emitted so far. */
function lastTimeline() {
  const call = warn.mock.calls.at(-1) ?? debug.mock.calls.at(-1);
  expect(call).toBeDefined();
  return call![1] as Record<string, unknown>;
}

beforeEach(() => {
  vi.useFakeTimers();
  __resetShellDiagnosticsForTests();
  warn.mockClear();
  debug.mockClear();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("shell open timeline", () => {
  it("reports the first connect of a page load even when it was healthy", () => {
    beginShellAttempt("node-1");
    noteShellStage("node-1", "token", "connecting");
    noteShellStage("node-1", "socket", "connecting");
    noteShellStage("node-1", "ready", "open");
    noteShellStage("node-1", "firstByte", "open");
    vi.advanceTimersByTime(5_000);

    expect(warn).toHaveBeenCalledTimes(1);
    expect(lastTimeline()).toMatchObject({
      why: "settled",
      nodeId: "node-1",
      attempt: 1,
      missing: [],
      sessionStatus: "open",
    });
  });

  it("names the stages that never came", () => {
    beginShellAttempt("node-1");
    noteShellStage("node-1", "token", "connecting");
    vi.advanceTimersByTime(5_000);

    // "It never loaded" is a claim about a specific stage having no stamp.
    expect(lastTimeline()).toMatchObject({
      why: "settled",
      missing: ["socket", "ready", "firstByte"],
      sessionStatus: "connecting",
    });
    expect(warn).toHaveBeenCalledTimes(1);
  });

  it("takes a second look at an attempt that was still in flight, keeping its stamps", () => {
    // The 30-second case: at 5 s the line can only say "nothing yet". Unless
    // the attempt survives to be reported again, the stamps that say where the
    // wait actually went are thrown away with it.
    beginShellAttempt("node-1");
    noteShellStage("node-1", "token", "connecting");
    vi.advanceTimersByTime(5_000);
    expect(lastTimeline()).toMatchObject({
      why: "settled",
      missing: ["socket", "ready", "firstByte"],
    });

    noteShellStage("node-1", "socket", "connecting");
    noteShellStage("node-1", "ready", "open");
    noteShellStage("node-1", "firstByte", "open");
    vi.advanceTimersByTime(15_000);

    expect(warn).toHaveBeenCalledTimes(2);
    expect(lastTimeline()).toMatchObject({ why: "late", missing: [], sessionStatus: "open" });
    expect(Object.keys(lastTimeline().stages as object).sort()).toEqual([
      "firstByte",
      "ready",
      "socket",
      "token",
    ]);
  });

  it("stops reporting an attempt after its second look", () => {
    beginShellAttempt("node-1");
    noteShellStage("node-1", "token", "connecting");
    vi.advanceTimersByTime(30_000);

    expect(warn).toHaveBeenCalledTimes(2);
  });

  it("keeps a healthy later connect at debug so the log stays readable", () => {
    beginShellAttempt("node-1");
    for (const stage of ["token", "socket", "ready", "firstByte"] as const) {
      noteShellStage("node-1", stage, "open");
    }
    vi.advanceTimersByTime(5_000);
    warn.mockClear(); // the first connect of the page has said its piece

    beginShellAttempt("node-1");
    for (const stage of ["token", "socket", "ready", "firstByte"] as const) {
      noteShellStage("node-1", stage, "open");
    }
    vi.advanceTimersByTime(5_000);

    expect(warn).not.toHaveBeenCalled();
    expect(debug).toHaveBeenCalledTimes(1);
    expect(lastTimeline()).toMatchObject({ attempt: 2, missing: [] });
  });

  it("flags a remount whose dead emulator took the prompt and the live one got none", () => {
    // The shape of the suspected failure: the session frame flips `sessionKey`
    // right after the connect, React tears the first xterm down, the node's
    // bytes are already on their way, and the prompt lands in the instance
    // that is being disposed — the visible one starts blank on an idle PTY.
    beginShellAttempt("node-1");
    for (const stage of ["token", "socket", "ready", "firstByte"] as const) {
      noteShellStage("node-1", stage, "open");
    }
    vi.advanceTimersByTime(5_000);
    warn.mockClear(); // the healthy first connect has said its piece

    beginShellAttempt("node-1");
    for (const stage of ["token", "socket", "ready", "firstByte"] as const) {
      noteShellStage("node-1", stage, "open");
    }
    // The remount overlaps: the first instance was still subscribed when the
    // prompt arrived, and the second one mounts after it.
    const first = beginShellPaneInstance("node-1");
    noteShellPaneBytes(first, 296);
    disposeShellPaneInstance(first);
    const live = beginShellPaneInstance("node-1");
    vi.advanceTimersByTime(5_000);

    expect(warn).toHaveBeenCalledTimes(1);
    expect(lastTimeline()).toMatchObject({
      attempt: 2,
      panes: [
        { paneId: first.paneId, received: 296, disposed: true, afterDispose: 0 },
        { paneId: live.paneId, received: 0, disposed: false, afterDispose: 0 },
      ],
    });
  });

  it("reports an attempt abandoned by a close-and-reopen inside the window", () => {
    beginShellAttempt("node-1");
    noteShellStage("node-1", "token", "connecting");
    beginShellAttempt("node-1");

    expect(warn).toHaveBeenCalledTimes(1);
    expect(lastTimeline()).toMatchObject({
      why: "superseded",
      attempt: 1,
      missing: ["socket", "ready", "firstByte"],
    });
  });

  it("does not treat a pane that mounted with no connect in flight as missing stages", () => {
    // A restored tab (or a remount after the connect finished) mounts an
    // emulator with no attempt behind it. Its stages cannot exist, so it must
    // not be reported as an anomalous open.
    beginShellPaneInstance("node-1");
    vi.advanceTimersByTime(5_000);

    expect(warn).not.toHaveBeenCalled();
    expect(debug).toHaveBeenCalledTimes(1);
  });

  it("stamps a stage once, so a flood of output does not move firstByte", () => {
    beginShellAttempt("node-1");
    noteShellStage("node-1", "firstByte", "open");
    for (let i = 0; i < 5; i += 1) noteShellStage("node-1", "firstByte", "open");
    vi.advanceTimersByTime(5_000);

    const stages = lastTimeline().stages as Record<string, number>;
    expect(Object.keys(stages)).toEqual(["firstByte"]);
    expect(stages.firstByte).toBeGreaterThanOrEqual(0);
  });

  it("ignores stages for a node with no attempt", () => {
    expect(() => noteShellStage("node-1", "token")).not.toThrow();
    vi.advanceTimersByTime(5_000);
    expect(warn).not.toHaveBeenCalled();
    expect(debug).not.toHaveBeenCalled();
  });
});