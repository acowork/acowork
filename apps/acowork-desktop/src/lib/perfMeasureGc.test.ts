/**
 * perfMeasureGc — the dev-only reclamation of React's component measures.
 *
 * The property worth locking is the *bound*: measures are dropped on a timer
 * rather than left to accumulate, because the accumulation is what grows the
 * renderer without limit (see perfMeasureGc.ts). The second property is
 * idempotence — a hot reload must not stack intervals, or the reclamation
 * itself becomes per-frame work.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PERF_MEASURE_GC_INTERVAL_MS, installPerfMeasureGc } from "./perfMeasureGc";

let dispose: (() => void) | undefined;

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  dispose?.();
  dispose = undefined;
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("installPerfMeasureGc", () => {
  it("clears accumulated measures on the interval, not before", () => {
    const clear = vi.spyOn(performance, "clearMeasures").mockImplementation(() => {});
    dispose = installPerfMeasureGc();

    expect(clear).not.toHaveBeenCalled();
    vi.advanceTimersByTime(PERF_MEASURE_GC_INTERVAL_MS - 1);
    expect(clear).not.toHaveBeenCalled();

    vi.advanceTimersByTime(1);
    expect(clear).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(PERF_MEASURE_GC_INTERVAL_MS * 3);
    expect(clear).toHaveBeenCalledTimes(4);
  });

  it("honours a custom interval", () => {
    const clear = vi.spyOn(performance, "clearMeasures").mockImplementation(() => {});
    dispose = installPerfMeasureGc(1000);

    vi.advanceTimersByTime(3000);
    expect(clear).toHaveBeenCalledTimes(3);
  });

  it("stacks no second interval when installed twice", () => {
    const clear = vi.spyOn(performance, "clearMeasures").mockImplementation(() => {});
    const first = installPerfMeasureGc();
    const second = installPerfMeasureGc();
    dispose = first;

    expect(second).toBe(first);
    vi.advanceTimersByTime(PERF_MEASURE_GC_INTERVAL_MS);
    expect(clear).toHaveBeenCalledTimes(1);
  });

  it("stops clearing once disposed, and can be installed again", () => {
    const clear = vi.spyOn(performance, "clearMeasures").mockImplementation(() => {});
    const first = installPerfMeasureGc();
    vi.advanceTimersByTime(PERF_MEASURE_GC_INTERVAL_MS);
    expect(clear).toHaveBeenCalledTimes(1);

    first();
    vi.advanceTimersByTime(PERF_MEASURE_GC_INTERVAL_MS * 5);
    expect(clear).toHaveBeenCalledTimes(1);

    dispose = installPerfMeasureGc();
    vi.advanceTimersByTime(PERF_MEASURE_GC_INTERVAL_MS);
    expect(clear).toHaveBeenCalledTimes(2);
  });
});