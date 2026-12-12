// @vitest-environment jsdom
/**
 * The locate effect has exactly one placement mechanism — the virtualized list
 * handle (AGENTS.md: a transcript row is never located by a DOM selector, and
 * off-viewport rows are not in the DOM at all). Behaviour pinned here:
 *
 *  - `scrollToSeq` true  → highlight the seq and park the follow, stamp stays
 *    until the fade ends (the surface clears it through `clearLocate`);
 *  - `scrollToSeq` false → the ONE meaning of "stale stamp": the seq is absent
 *    from the loaded window, so drop it instead of stranding a highlight;
 *  - no seq stamped → no scroll, no clear.
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useLocateMessage } from "./useLocateMessage";

/** Mirrors LOCATE_FADE_MS in the hook. */
const LOCATE_FADE_MS = 5000;

function mount(seq: number | null, placed = true) {
  const scrollToSeq = vi.fn(() => placed);
  const clearLocate = vi.fn();
  const onLocate = vi.fn();
  const view = renderHook(
    ({ stamp }: { stamp: number | null }) =>
      useLocateMessage(stamp, clearLocate, scrollToSeq, onLocate),
    { initialProps: { stamp: seq } },
  );
  return { ...view, scrollToSeq, clearLocate, onLocate };
}

describe("useLocateMessage", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("highlights a placed seq and parks the follow for the fade", () => {
    const { result, scrollToSeq, onLocate, clearLocate } = mount(42);
    expect(scrollToSeq).toHaveBeenCalledWith(42);
    expect(result.current).toBe(42);
    // Taking the reader out of the follow is part of placing the row: a
    // downward jump carries no scroll event, so the anchor would ride the
    // next commit back to the tail.
    expect(onLocate).toHaveBeenCalledTimes(1);
    expect(clearLocate).not.toHaveBeenCalled();
  });

  it("clears the stamp when the seq is not in the loaded window", () => {
    const { result, clearLocate, onLocate } = mount(42, false);
    expect(result.current).toBeNull();
    expect(clearLocate).toHaveBeenCalledTimes(1);
    expect(onLocate).not.toHaveBeenCalled();
  });

  it("drops the highlight and the stamp when the fade ends", () => {
    const { result, clearLocate } = mount(7);
    expect(result.current).toBe(7);
    act(() => {
      vi.advanceTimersByTime(LOCATE_FADE_MS);
    });
    expect(result.current).toBeNull();
    expect(clearLocate).toHaveBeenCalledTimes(1);
  });

  it("does nothing while no seq is stamped", () => {
    const { result, scrollToSeq, clearLocate } = mount(null);
    expect(scrollToSeq).not.toHaveBeenCalled();
    expect(clearLocate).not.toHaveBeenCalled();
    expect(result.current).toBeNull();
  });

  it("does not re-issue the scroll when only the handle identity changes", () => {
    // The effect is keyed on the stamp on purpose: the surfaces pass a fresh
    // arrow every render, and re-running per render would fight the reader's
    // own scroll. (The list arms its own convergence for late-ref windows.)
    const scrollToSeq = vi.fn(() => true);
    const view = renderHook(() =>
      useLocateMessage(99, () => {}, () => scrollToSeq(), () => {}),
    );
    expect(scrollToSeq).toHaveBeenCalledTimes(1);
    view.rerender();
    expect(scrollToSeq).toHaveBeenCalledTimes(1);
  });
});
