// The commit budget (lib/frameBudget.ts): a high-frequency source must not be
// wired straight into setState — the latest arguments win and at most one
// commit lands per FRAME_BUDGET_HZ window, on any display (a 144 Hz one fires
// rAF 144 times a second, so the gate is the clock, not the frame).
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FRAME_BUDGET_HZ, MIN_FRAME_GAP_MS, createCoalesced } from "./frameBudget";

describe("createCoalesced", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) =>
      setTimeout(() => cb(0), 16),
    );
    vi.stubGlobal("cancelAnimationFrame", (id: number) => clearTimeout(id));
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("collapses a burst into one call with the latest arguments", () => {
    const spy = vi.fn();
    const c = createCoalesced(spy);

    for (let i = 0; i < 200; i += 1) c.call(i);
    expect(spy).not.toHaveBeenCalled();

    vi.advanceTimersByTime(16);
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(199);
  });

  it("keeps a 1000 Hz source at the budget", () => {
    const spy = vi.fn();
    const c = createCoalesced(spy);
    // 1 s of a 1 ms source (a 1000 Hz mouse): ~1000 `call`s.
    for (let ms = 0; ms < 1000; ms += 1) {
      c.call(ms);
      vi.advanceTimersByTime(1);
    }
    // 60/s is the ceiling. Never a commit per event.
    expect(spy.mock.calls.length).toBeLessThanOrEqual(FRAME_BUDGET_HZ + 1);
    // …and it is not starved either: the budget is actually being used.
    expect(spy.mock.calls.length).toBeGreaterThan(FRAME_BUDGET_HZ / 2);
  });

  it("honours a 144 Hz display: two frames are not two commits", () => {
    const spy = vi.fn();
    const c = createCoalesced(spy);
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) =>
      setTimeout(() => cb(0), 7),
    );

    c.call("a");
    vi.advanceTimersByTime(7);
    expect(spy).toHaveBeenCalledTimes(1);

    c.call("b");
    vi.advanceTimersByTime(7);
    // 14 ms < MIN_FRAME_GAP_MS, so the second commit waits for the budget.
    expect(spy).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(MIN_FRAME_GAP_MS);
    expect(spy).toHaveBeenCalledTimes(2);
    expect(spy).toHaveBeenLastCalledWith("b");
  });

  it("drops a pending flush on cancel (unmount)", () => {
    const spy = vi.fn();
    const c = createCoalesced(spy);
    c.call(1);
    c.cancel();
    vi.advanceTimersByTime(100);
    expect(spy).not.toHaveBeenCalled();
  });
});