/**
 * `clampedScrollToFn` — the one scroll writer every virtualized surface hands to
 * virtual-core.
 *
 * What this file pins is the request/achieve loop: a target past the current end
 * is a race the DOM loses (the size that answers "the bottom" has not been laid
 * out yet), and the write is clamped. A clamped write fires no scroll event, so
 * the virtualizer's own offset bookkeeping and its `scrollAdjustments`
 * accumulator both keep pre-growth values, and the next adjustment lands a few
 * pixels short of the new end. That residue is the visible down-then-up beat on
 * every session restore, so the settle-to-end retry is a contract, not an
 * optimisation.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { clampedScrollToFn } from "./VirtualRowList";

interface FakeScroller {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}

/** A scroll element that clamps like a browser does, and counts its writes. */
function makeElement(height: number, viewport: number) {
  const el = {
    scrollHeight: height,
    clientHeight: viewport,
    writes: 0,
    // `clampedScrollToFn` pushes the new total into the sizer before it reads
    // the max; a bare object has no sizer to find.
    querySelector: () => null,
  };
  let top = 0;
  Object.defineProperty(el, "scrollTop", {
    get: () => top,
    set: (value: number) => {
      el.writes++;
      top = Math.max(0, Math.min(value, el.scrollHeight - el.clientHeight));
    },
  });
  return el as typeof el & FakeScroller & { writes: number };
}

type Fn = typeof clampedScrollToFn;
const call = (el: unknown, offset: number, adjustments = 0, scrollOffset = 0) =>
  (clampedScrollToFn as unknown as (
    offset: number,
    options: { adjustments?: number },
    instance: unknown,
  ) => void)(offset, { adjustments }, {
    scrollElement: el,
    options: { horizontal: false },
    scrollOffset,
    // The shell syncs the sizer to the virtualizer's total before it reads the
    // max; this fake has no sizer, so the total is the element's own height.
    getTotalSize: () => (el as FakeScroller).scrollHeight,
  }) as ReturnType<Fn>;

describe("clampedScrollToFn: a request past the end settles on the end", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) =>
      setTimeout(() => cb(0), 0) as unknown as number,
    );
    vi.stubGlobal("cancelAnimationFrame", (id: number) => clearTimeout(id));
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("lands on the end once layout carries the new size", () => {
    // The measurement says "bottom = 7881", the DOM only knows 7829 so far.
    const el = makeElement(8564, 735);
    call(el, 7829, 52);
    expect(el.scrollTop).toBe(7829); // clamped, exactly what the browser does

    el.scrollHeight = 8616; // the commit that applies the new total size lands
    vi.advanceTimersByTime(1);

    expect(el.scrollTop).toBe(8616 - 735); // 7881 — the true end, not 4px short
  });

  it("does not retry a write the DOM honoured", () => {
    const el = makeElement(8616, 735);
    call(el, 7000);
    vi.advanceTimersByTime(1);
    expect(el.writes).toBe(1);
    expect(el.scrollTop).toBe(7000);
  });

  it("a later in-range write cancels the pending retry (the reader scrolled away)", () => {
    const el = makeElement(8564, 735);
    call(el, 7829, 52); // past the end → retry armed
    call(el, 1000); // the reader took over
    el.scrollHeight = 8616;
    vi.advanceTimersByTime(1);
    expect(el.scrollTop).toBe(1000);
  });

  it("joins an in-flight retry instead of queueing another", () => {
    const el = makeElement(8564, 735);
    call(el, 7829, 52);
    call(el, 7829, 52);
    el.scrollHeight = 8616;
    vi.advanceTimersByTime(1);
    expect(el.scrollTop).toBe(7881);
  });
});