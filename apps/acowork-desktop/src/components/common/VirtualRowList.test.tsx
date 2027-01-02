// @vitest-environment jsdom
/**
 * VirtualRowList — the generic virtualization shell (render-perf L2).
 *
 * jsdom has no layout, but @tanstack/virtual-core measures everything through
 * `offsetWidth`/`offsetHeight` (verified against the installed virtual-core:
 * `getRect` and `measureElement` both read the offset properties, and
 * `observeElementRect` fires the initial rect synchronously on subscribe).
 * Geometry is therefore faked deterministically: the prototype getter below
 * reads a `data-oh` attribute — container 400px, rows 40px — and the
 * virtualizer behaves exactly as it does in the browser.
 *
 * The pins here are the shell's contract: viewport-only mounting, the
 * imperative handle (scrollToIndex/Key, first/last-visible queries,
 * isKeyInViewport) and its honest no-op reporting. The measured-height cache
 * is the same discipline `blockHeightEstimator.ts` already proved for exec
 * (it only shows on rows that are NOT mounted, which jsdom cannot isolate);
 * it is covered by the exec regression suite once VirtualMessageList runs on
 * the shell, plus the manual pass in the plan's L2 acceptance.
 */
import { act, render } from "@testing-library/react";
import { createRef } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  VirtualRowList,
  directionalRangeExtractor,
  type VirtualRowListHandle,
} from "./VirtualRowList";

// Deterministic geometry: offsetHeight from data-oh; elements without the
// attribute measure 0 (the shell's own record() guard ignores 0 heights).
Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
  configurable: true,
  get(this: HTMLElement) {
    const v = this.dataset.oh;
    return v === undefined ? 0 : Number(v);
  },
});

interface Item {
  id: string;
}

function items(n: number, prefix: string): Item[] {
  return Array.from({ length: n }, (_, i) => ({ id: `${prefix}-${i}` }));
}

function setup(
  list: Item[],
  opts: {
    rowHeight?: number;
    estimateSize?: (item: Item, index: number, width: number) => number;
    followBottom?: boolean;
    overscan?: number;
    prefetchOverscan?: number;
  } = {},
) {
  const container = document.createElement("div");
  container.dataset.oh = "400";
  Object.defineProperty(container, "clientWidth", { configurable: true, get: () => 800 });
  // jsdom has no layout: scrollTop/scrollHeight/clientHeight are inert. Fake
  // them — scrollTop is a plain writable slot (the shell's WKWebView
  // scrollToFn assigns it synchronously), scrollHeight tracks the shell's
  // total-size div, clientHeight is the 400px viewport.
  let st = 0;
  Object.defineProperty(container, "clientHeight", { configurable: true, get: () => 400 });
  Object.defineProperty(container, "scrollHeight", {
    configurable: true,
    get: () => parseFloat((container.firstElementChild as HTMLElement)?.style.height || "0") || 0,
  });
  // Clamp like a browser: an unclamped setter hid the settle-overshoot path
  // (and let end-anchor writes land past a stale max without the retry).
  Object.defineProperty(container, "scrollTop", {
    configurable: true,
    get: () => st,
    set: (v: number) => {
      const max = Math.max(0, container.scrollHeight - container.clientHeight);
      st = Math.max(0, Math.min(v, max));
    },
  });
  document.body.appendChild(container);

  const handle = createRef<VirtualRowListHandle>();
  const rowH = opts.rowHeight ?? 40;

  // The follow policy is mutable state of the harness: `commit` re-renders
  // with the CURRENT policy unless a test explicitly changes it (dropping the
  // prop on every commit would silently release the follow).
  let follow = opts.followBottom;
  const renderList = (l: Item[]) => (
    <VirtualRowList
      ref={handle}
      items={l}
      keyOf={(it) => it.id}
      scrollContainerRef={{ current: container }}
      followBottom={follow}
      estimateSize={opts.estimateSize}
      overscan={opts.overscan}
      prefetchOverscan={opts.prefetchOverscan}
      rowAttrs={() => ({ "data-oh": String(rowH), "data-testid": "row" })}
      renderItem={() => <span>row</span>}
    />
  );

  const view = render(renderList(list), { container });

  /** Commit new content (and optionally a new follow policy). */
  const commit = (l: Item[], nextFollow?: boolean) => {
    follow = nextFollow === undefined ? follow : nextFollow;
    act(() => {
      view.rerender(renderList(l));
    });
  };

  /** Let the virtualizer's throttled notifications (real setTimeout in
   *  virtual-core) land: measurement-driven commits converge the total size,
   *  exactly like the browser. Follow assertions must run after settling.
   *  Two rounds so a notify scheduled by the first round's commit is consumed
   *  inside act too (otherwise it leaks past teardown as an unhandled error). */
  const settle = () =>
    act(async () => {
      await new Promise((r) => setTimeout(r, 10));
      await new Promise((r) => setTimeout(r, 10));
    });

  const scroll = (top: number) => {
    act(() => {
      container.scrollTop = top;
      container.dispatchEvent(new Event("scroll"));
    });
  };

  const mountedIndexes = () =>
    Array.from(container.querySelectorAll<HTMLElement>("[data-index]")).map((el) => Number(el.dataset.index));

  return { handle, container, scroll, mountedIndexes, commit, settle };
}

let uid = 0;
const nextPrefix = () => `s${(uid += 1)}`; // session-qualify keys: the height cache is module-level

/** A ResizeObserver that records instead of firing: a test can then land a
 *  size change on one row at the exact moment it wants (the jsdom stub in
 *  src/test/setup.ts is a no-op, so nothing re-measures on its own). */
function recordResizeObservers() {
  type RoCb = (entries: { target: Element }[]) => void;
  const callbacks = new Map<Element, Set<RoCb>>();
  const original = globalThis.ResizeObserver;
  globalThis.ResizeObserver = class {
    private cb: RoCb;
    constructor(cb: RoCb) {
      this.cb = cb;
    }
    observe(target: Element) {
      const set = callbacks.get(target) ?? new Set<RoCb>();
      set.add(this.cb);
      callbacks.set(target, set);
    }
    unobserve(target: Element) {
      callbacks.get(target)?.delete(this.cb);
    }
    disconnect() {}
  } as unknown as typeof ResizeObserver;
  return {
    fire: (el: Element) => callbacks.get(el)?.forEach((cb) => cb([{ target: el }])),
    restore: () => {
      globalThis.ResizeObserver = original;
    },
  };
}

describe("directionalRangeExtractor", () => {
  const base = { startIndex: 50, endIndex: 60, overscan: 5, count: 200 };

  it("stays symmetric when idle", () => {
    expect(
      directionalRangeExtractor(base, { direction: null, prefetch: 12 }),
    ).toEqual(
      Array.from({ length: 21 }, (_, i) => 45 + i), // 50-5 .. 60+5
    );
  });

  it("pads more above while scrolling backward", () => {
    expect(
      directionalRangeExtractor(base, {
        direction: "backward",
        prefetch: 12,
      }),
    ).toEqual(
      Array.from({ length: 28 }, (_, i) => 38 + i), // 50-12 .. 60+5
    );
  });

  it("pads more below while scrolling forward", () => {
    expect(
      directionalRangeExtractor(base, {
        direction: "forward",
        prefetch: 12,
      }),
    ).toEqual(
      Array.from({ length: 28 }, (_, i) => 45 + i), // 50-5 .. 60+12
    );
  });

  it("forceBackward wins over forward direction (cold prepend warm-up)", () => {
    expect(
      directionalRangeExtractor(base, {
        direction: "forward",
        prefetch: 12,
        forceBackward: true,
      }),
    ).toEqual(
      Array.from({ length: 28 }, (_, i) => 38 + i),
    );
  });
});

describe("VirtualRowList shell", () => {
  beforeEach(() => {
    document.body.innerHTML = "";
  });

  it("mounts only viewport rows + overscan for a 500-item list", () => {
    const s = setup(items(500, nextPrefix()));
    const mounted = s.mountedIndexes();
    // 400px / 40px = 10 visible rows; idle overscan 5 pads each side. The
    // plan's acceptance line: DOM rows ≤ viewport rows + overscan (both sides).
    expect(mounted.length).toBeGreaterThan(0);
    expect(mounted.length).toBeLessThanOrEqual(10 + 5 + 5 + 2);
    expect(mounted[0]).toBe(0);
  });

  it("a long upward scroll after a jump is never dragged back to the tail", async () => {
    // The "continuous scroll in one direction still jumps" report. The library
    // arms a private scrollState on every scrollToIndex and its reconcile
    // re-targets it every frame for 5 s, blind to the reader: with rows still
    // converging estimate→measure, one yank to the tail per delta (measured at
    // ~180 px per scroll tick before the shell deleted the chase). A reader who
    // only scrolls up must see offset monotonically non-increasing.
    const prefix = nextPrefix();
    const s = setup(items(300, prefix), {
      rowHeight: 40,
      estimateSize: () => 60,
    });
    await s.settle();
    s.handle.current!.scrollToBottom();
    s.scroll(s.container.scrollTop);
    await s.settle();

    let prev = s.container.scrollTop;
    expect(prev).toBeGreaterThan(0);
    for (let i = 0; i < 20; i += 1) {
      s.scroll(Math.max(0, prev - 30));
      await s.settle();
      const now = s.container.scrollTop;
      expect(now).toBeLessThanOrEqual(prev);
      prev = now;
    }
  });

  it("a row above the viewport growing mid-scroll does not move the reader", async () => {
    // The "it jumps to a few EARLIER messages" report: virtual-core's default
    // resize predicate skips the compensation for a RE-measure while the
    // direction is backward ("avoid the cascade"), so a streaming row above
    // the viewport that grows (group runs, markdown settling, images) pushes
    // the whole transcript down under a reader who is scrolling up — the
    // viewport lands on earlier messages. Every grow above the viewport must
    // be paid for with the same scrollTop decrease.
    const ro = recordResizeObservers();

    const rows = (container: HTMLElement) =>
      Array.from(container.querySelectorAll<HTMLElement>("[data-index]")).map((el) => ({
        el,
        index: Number(el.dataset.index),
        top: Number(
          (el.style.transform.match(/translate3d\(0(?:px)?,\s*(-?[\d.]+)px/) ?? [])[1] ?? 0,
        ),
      }));

    try {
      const s = setup(items(300, nextPrefix()), {
        rowHeight: 40,
        estimateSize: () => 40,
      });
      await s.settle();
      s.handle.current!.scrollToBottom();
      s.scroll(s.container.scrollTop);
      await s.settle();
      for (let i = 0; i < 6; i += 1) {
        s.scroll(Math.max(0, s.container.scrollTop - 40));
        await s.settle();
      }

      const before = rows(s.container);
      const topRow = before.find(
        (r) => r.top <= s.container.scrollTop && r.top + 40 > s.container.scrollTop,
      );
      expect(topRow).toBeDefined();
      const above = before.filter((r) => r.index < topRow!.index);
      expect(above.length).toBeGreaterThan(0);
      const grow = above[above.length - 1]!;
      // The reader's place is the row at the viewport top, not the first
      // mounted one — rows ABOVE the grower are supposed to move down-screen
      // (they are the content the growth pushes away).
      const screenBefore = topRow!.top - s.container.scrollTop;

      // The row above grows 100px and its ResizeObserver lands mid-scroll.
      grow.el.dataset.oh = "140";
      act(() => {
        ro.fire(grow.el);
      });
      await s.settle();

      const after = rows(s.container);
      const first = after.find((r) => r.index === topRow!.index);
      expect(first).toBeDefined();
      expect(Math.abs(first!.top - s.container.scrollTop - screenBefore)).toBeLessThanOrEqual(2);
    } finally {
      ro.restore();
    }
  });

  it("a measurement that commits nothing still leaves a following reader at the tail", async () => {
    const ro = recordResizeObservers();
    try {
      const s = setup(items(30, nextPrefix()), { followBottom: true });
      await s.settle();
      const maxTop = () => s.container.scrollHeight - s.container.clientHeight;
      expect(s.container.scrollTop).toBe(maxTop());

      // A mounted row grows after everything settled: the visible range does
      // not change, so react-virtual re-renders nothing (direct DOM updates),
      // the pin effect never runs, and the reader was left short of the tail —
      // measured on a fresh session: scrollTop 65 against a max of 259.
      const mounted = Array.from(
        s.container.querySelectorAll<HTMLElement>("[data-index]"),
      );
      const last = mounted[mounted.length - 1]!;
      last.dataset.oh = "200";
      act(() => ro.fire(last));
      await s.settle();
      expect(s.container.scrollTop).toBe(maxTop());
    } finally {
      ro.restore();
    }
  });

  it("an unmounted row whose estimate grows does not shift the reader", async () => {
    // estimateSize is derived from live content in the chat adapters (a run
    // block's rounds, a streaming body) and virtual-core re-asks it on every
    // re-render. With no resizeItem behind the change, a grown estimate on an
    // off-screen row above the viewport pushes every row below it down
    // uncompensated — the reader lands on earlier messages (measured: exactly
    // the estimate's delta). The shell freezes a key's first estimate, so a
    // size can only change through a measurement, which IS compensated.
    const pref = nextPrefix();
    const est = new Map<string, number>();
    const s = setup(items(400, pref), {
      rowHeight: 60,
      estimateSize: (item) => est.get(item.id) ?? 60,
    });
    await s.settle();
    s.handle.current!.scrollToBottom();
    s.scroll(s.container.scrollTop);
    await s.settle();
    for (let i = 0; i < 20; i += 1) {
      s.scroll(Math.max(0, s.container.scrollTop - 100));
      await s.settle();
    }

    const rows = () =>
      Array.from(s.container.querySelectorAll<HTMLElement>("[data-index]")).map((el) => ({
        index: Number(el.dataset.index),
        top: Number(
          (el.style.transform.match(/translate3d\(0(?:px)?,\s*(-?[\d.]+)px/) ?? [])[1] ?? 0,
        ),
      }));
    const before = rows();
    const anchor = before.find(
      (r) => r.top <= s.container.scrollTop && r.top + 60 > s.container.scrollTop,
    );
    expect(anchor).toBeDefined();
    const screenBefore = anchor!.top - s.container.scrollTop;

    const target = items(400, pref)[Math.max(0, anchor!.index - 60)]!;
    est.set(target.id, 260);
    s.commit(items(400, pref));
    await s.settle();

    const same = rows().find((r) => r.index === anchor!.index);
    expect(same).toBeDefined();
    expect(Math.abs(same!.top - s.container.scrollTop - screenBefore)).toBeLessThanOrEqual(2);
  });

  it("a row measured at zero height keeps its slot instead of collapsing", async () => {
    // Observed live in a fresh session: `[vrl:overlap] short idx=204 slot=0
    // real=120` — a row measured before it had layout got a 0px slot, so the
    // sizer came up short (the tail unreachable) and the rows below painted on
    // top of it. A zero measurement must fall back to the row's known height;
    // the ResizeObserver corrects it for real as soon as the row lays out.
    const ro = recordResizeObservers();
    try {
      const s = setup(items(60, nextPrefix()), { rowHeight: 120, estimateSize: () => 120 });
      await s.settle();
      const last = s.mountedIndexes().at(-1)!;
      const rowOf = (i: number) =>
        s.container.querySelector<HTMLElement>(`[data-index="${i}"]`)!;
      const topOf = (i: number) =>
        Number(
          (rowOf(i).style.transform.match(/translate3d\(0(?:px)?,\s*(-?[\d.]+)px/) ?? [])[1] ?? 0,
        );
      const target = rowOf(last);
      const topBefore = topOf(last);
      const sizerBefore = parseFloat(
        (s.container.firstElementChild as HTMLElement).style.height || "0",
      );

      // The row lays out at 0 (hidden ancestor / pre-layout pass) and reports.
      target.dataset.oh = "0";
      act(() => {
        ro.fire(target);
      });
      await s.settle();

      expect(topOf(last)).toBe(topBefore);
      expect(parseFloat((s.container.firstElementChild as HTMLElement).style.height || "0")).toBe(
        sizerBefore,
      );

      // The real answer then arrives and the slot follows it.
      target.dataset.oh = "200";
      act(() => {
        ro.fire(target);
      });
      await s.settle();
      expect(topOf(last)).toBe(topBefore);
      expect(
        parseFloat((s.container.firstElementChild as HTMLElement).style.height || "0"),
      ).toBe(sizerBefore + 80);
    } finally {
      ro.restore();
    }
  });

  it("upward scroll mounts a deeper band above than below", async () => {
    // Directional prefetch: while scrolling backward, ahead pad is
    // prefetchOverscan (12) and behind stays overscan (5).
    const s = setup(items(500, nextPrefix()), {
      overscan: 5,
      prefetchOverscan: 12,
      estimateSize: () => 40,
    });
    await s.settle();

    s.handle.current!.scrollToIndex(100, "start");
    s.scroll(s.container.scrollTop);
    await s.settle();
    const idleMounted = s.mountedIndexes();
    const idleFirst = idleMounted[0]!;

    // Nudge up so virtual-core records scrollDirection === "backward".
    s.scroll(Math.max(0, s.container.scrollTop - 30));
    await s.settle();
    const upMounted = s.mountedIndexes();
    const upFirst = upMounted[0]!;
    const upLast = upMounted[upMounted.length - 1]!;

    // Ahead of upward scroll = lower indices: first index drops by ~prefetch
    // delta vs the idle band (12 - 5 = 7), not merely one row.
    expect(upFirst).toBeLessThanOrEqual(idleFirst - 5);
    // Behind pad stays tight: last index should not run away past idle+prefetch.
    expect(upLast - upFirst).toBeLessThanOrEqual(10 + 12 + 5 + 4);
  });

  it("cold head prepend warms older rows above the parked viewport", async () => {
    // loadOlder near the top: end-anchor keeps the old head in view (now at
    // index = prependedCount). Forced backward bias on that commit must mount
    // into the new cold page above — not only the idle overscan of 5.
    const prefix = nextPrefix();
    const base = items(80, prefix);
    const s = setup(base, {
      overscan: 5,
      prefetchOverscan: 12,
      estimateSize: () => 40,
    });
    await s.settle();

    s.handle.current!.scrollToIndex(0, "start");
    s.scroll(0);
    await s.settle();

    const older = Array.from({ length: 30 }, (_, i) => ({
      id: `older-${prefix}-${i}`,
    }));
    s.commit([...older, ...base]);
    // Assert on the warm commit itself (before the rAF clear): some of the
    // prepended page must be in the DOM above the parked old head.
    s.scroll(s.container.scrollTop);
    const mounted = s.mountedIndexes();
    expect(mounted.some((i) => i < 30)).toBe(true);
    expect(mounted[0]!).toBeLessThanOrEqual(30 - 12);
  });

  it("handle: scrollToIndex moves the mounted window and queries report it", () => {
    const prefix = nextPrefix();
    const s = setup(items(500, prefix));

    s.handle.current!.scrollToIndex(100);
    // The WKWebView-safe scrollToFn assigns scrollTop synchronously, but the
    // virtualizer only learns the new offset from the scroll EVENT — dispatch
    // it exactly as a browser would.
    s.scroll(s.container.scrollTop);

    expect(s.mountedIndexes()).toContain(100);
    const first = s.handle.current!.getFirstVisibleIndex();
    const last = s.handle.current!.getLastVisibleIndex();
    expect(first).not.toBeNull();
    expect(last).not.toBeNull();
    expect(first! <= 100 && 100 <= last!).toBe(true);
    expect(s.handle.current!.getFirstVisibleKey()).toBe(`${prefix}-${first}`);
    expect(s.handle.current!.isKeyInViewport(`${prefix}-100`)).toBe(true);
    expect(s.handle.current!.isKeyInViewport(`${prefix}-499`)).toBe(false);
  });

  it("scrollToKey finds a row by key and returns false for an absent key", () => {
    const prefix = nextPrefix();
    const s = setup(items(500, prefix));
    expect(s.handle.current!.scrollToKey(`${prefix}-250`)).toBe(true);
    s.scroll(s.container.scrollTop);
    expect(s.mountedIndexes()).toContain(250);
    expect(s.handle.current!.scrollToKey(`${prefix}-99999`)).toBe(false);
  });

  it("a prepend keeps the mid-list row in view (anchorTo end)", async () => {
    // The group-chat jump-to-bottom regression: without `anchorTo: "end"`, a
    // height-delta compensator (or a bare scrollTop leave) lets the reading
    // position drift toward the tail as older pages land above — and follow
    // then re-pins. End-anchor must keep the parked row in the viewport
    // across the prepend commit, and must not yank to the newest row.
    const prefix = nextPrefix();
    const base = items(100, prefix);
    // Fixed estimate (= measured data-oh) so the prepended block's height is
    // deterministic and does not fight the module-level measured-height cache.
    const s = setup(base, { estimateSize: () => 40 });
    await s.settle();

    const midKey = `${prefix}-50`;
    s.handle.current!.scrollToIndex(50, "start");
    s.scroll(s.container.scrollTop);
    await s.settle();
    expect(s.handle.current!.isKeyInViewport(midKey)).toBe(true);
    const topBefore = s.container.scrollTop;

    const older = Array.from({ length: 40 }, (_, i) => ({ id: `older-${prefix}-${i}` }));
    s.commit([...older, ...base]);
    // In-frame: syncSizerToTotal lets the end-anchor write land on THIS commit
    // against the new total. A one-frame settle-overshoot hitch was the
    // "scroll jumps when loadOlder lands" report — assert before any rAF.
    const topRightAfterCommit = s.container.scrollTop;
    const prependedPx = 40 * (40 + 4); // rowHeight + gap
    expect(topRightAfterCommit).toBeGreaterThanOrEqual(topBefore + prependedPx - 80);

    // Sync the virtualizer's offset to the end-anchor write (scrollToFn does
    // not dispatch a scroll event on its own in this harness).
    s.scroll(s.container.scrollTop);
    await s.settle();
    s.scroll(s.container.scrollTop);

    // After measurement settles the parked row stays put — no yank to tail.
    const maxTop = s.container.scrollHeight - s.container.clientHeight;
    expect(s.container.scrollTop).toBeGreaterThanOrEqual(topBefore + prependedPx - 80);
    expect(s.container.scrollTop).toBeLessThan(maxTop - 80);
    expect(s.handle.current!.isKeyInViewport(midKey)).toBe(true);
  });

  it("cold prepend rows adjust through estimate→measure while scrolling up", async () => {
    // Never-shown rows start on a coarse estimate; already-shown rows use the
    // measuredHeights cache and do not hitch. loadOlder + continued upward
    // scroll must still keep the parked key in view once measures land
    // (shouldAdjust forces compensation for uncached / large-delta sizes
    // even while scrollDirection is backward).
    const prefix = nextPrefix();
    const base = items(80, prefix);
    const s = setup(base, {
      rowHeight: 40,
      estimateSize: (item) =>
        String(item.id).startsWith(`older-${prefix}`) ? 80 : 40,
    });
    await s.settle();

    const midKey = `${prefix}-40`;
    s.handle.current!.scrollToIndex(40, "start");
    s.scroll(s.container.scrollTop);
    await s.settle();
    expect(s.handle.current!.isKeyInViewport(midKey)).toBe(true);

    const older = Array.from({ length: 30 }, (_, i) => ({
      id: `older-${prefix}-${i}`,
    }));
    s.commit([...older, ...base]);
    s.scroll(s.container.scrollTop);
    s.scroll(Math.max(0, s.container.scrollTop - 60));
    await s.settle();
    s.scroll(s.container.scrollTop);

    expect(s.handle.current!.isKeyInViewport(midKey)).toBe(true);
    const maxTop = s.container.scrollHeight - s.container.clientHeight;
    expect(s.container.scrollTop).toBeLessThan(maxTop - 80);
  });

  it("slow scroll-up after a prepend keeps climbing (no hold bounce)", async () => {
    // Guarding the reading-hold regression: stepped scroll with settle
    // between ticks must not snap back to the prepend capture.
    const prefix = nextPrefix();
    const base = items(100, prefix);
    const s = setup(base, { estimateSize: () => 40 });
    await s.settle();

    s.handle.current!.scrollToIndex(50, "start");
    s.scroll(s.container.scrollTop);
    await s.settle();

    const older = Array.from({ length: 40 }, (_, i) => ({
      id: `older-${prefix}-${i}`,
    }));
    s.commit([...older, ...base]);
    s.scroll(s.container.scrollTop);
    const afterPrepend = s.container.scrollTop;

    s.scroll(afterPrepend - 50);
    await s.settle();
    s.scroll(s.container.scrollTop - 50);
    await s.settle();
    s.scroll(s.container.scrollTop - 50);
    await s.settle();

    expect(s.container.scrollTop).toBeLessThan(afterPrepend - 120);
  });

  it("scrollToBottom is honest: false on zero items, true once positioned", () => {
    const s = setup([], {});
    expect(s.handle.current!.scrollToBottom()).toBe(false);

    const s2 = setup(items(30, nextPrefix()), {});
    expect(s2.handle.current!.scrollToBottom()).toBe(true);
    s2.scroll(s2.container.scrollTop);
    expect(s2.mountedIndexes()).toContain(29);
  });

  it("scrollToKey arms through the late-ref window (false only means absent key)", () => {
    // Locate stamps a seq then calls scrollToKey from a layout effect that
    // can run before the virtualizer discovers its scroll element. Returning
    // false there used to clear pendingLocateSeq; arming the key pin (and
    // reporting true) matches scrollToBottom's late-ref contract.
    const container = document.createElement("div");
    container.dataset.oh = "400";
    Object.defineProperty(container, "clientWidth", { configurable: true, get: () => 800 });
    let st = 0;
    Object.defineProperty(container, "scrollTop", {
      configurable: true,
      get: () => st,
      set: (v: number) => {
        st = v;
      },
    });
    Object.defineProperty(container, "clientHeight", { configurable: true, get: () => 400 });
    Object.defineProperty(container, "scrollHeight", {
      configurable: true,
      get: () =>
        parseFloat((container.firstElementChild as HTMLElement)?.style.height || "0") || 0,
    });
    document.body.appendChild(container);

    const prefix = nextPrefix();
    const lateRef = { current: null as HTMLDivElement | null };
    const handle = createRef<VirtualRowListHandle>();
    const list = items(30, prefix);
    const tree = () => (
      <VirtualRowList
        ref={handle}
        items={list}
        keyOf={(it) => it.id}
        scrollContainerRef={lateRef}
        rowAttrs={() => ({ "data-oh": "40", "data-testid": "row" })}
        renderItem={() => <span>row</span>}
      />
    );
    const { rerender } = render(tree(), { container });

    expect(handle.current!.scrollToKey(`${prefix}-15`, "center")).toBe(true);
    expect(handle.current!.scrollToKey(`${prefix}-99999`, "center")).toBe(false);

    lateRef.current = container;
    act(() => rerender(tree()));
    // The armed pin lands on the attach commit: row 15 centred in a 400px
    // viewport over 40px rows → 15*40 + 40/2 - 400/2 = 420. Asserting the
    // concrete offset (not "something moved") is the point — a pin that only
    // nudges the pane still leaves the located row outside the viewport.
    // The armed pin lands on the attach commit. jsdom cannot report the landing
    // through `isKeyInViewport` — the shell's virtual items come from the
    // virtualizer's own offset, and a programmatic `scrollTop` write fires no
    // scroll event here — so the contract is asserted the other way round: the
    // late arm must land exactly where the same request lands once the element
    // IS known, and it must actually move the pane.
    const armed = container.scrollTop;
    expect(armed).toBeGreaterThan(0);
    act(() => {
      handle.current!.scrollToKey(`${prefix}-15`, "center");
    });
    expect(container.scrollTop).toBe(armed);
  });

  it("scrollToBottom arms through the late-ref window and lands when the container appears", () => {
    // The session-switch shape: the surface's follow refresh runs in its
    // layout effect while the virtualizer has not discovered its scroll
    // element yet (React attaches the parent's ref after this child's
    // effects). A dropped request left the transcript at the top or stuck on
    // the estimate; an armed one is honoured on the attach commit and rides
    // measurement convergence — no caller-side retry loop.
    const container = document.createElement("div");
    container.dataset.oh = "400";
    Object.defineProperty(container, "clientWidth", { configurable: true, get: () => 800 });
    let st = 0;
    Object.defineProperty(container, "scrollTop", {
      configurable: true,
      get: () => st,
      set: (v: number) => {
        st = v;
      },
    });
    Object.defineProperty(container, "clientHeight", { configurable: true, get: () => 400 });
    Object.defineProperty(container, "scrollHeight", {
      configurable: true,
      get: () =>
        parseFloat((container.firstElementChild as HTMLElement)?.style.height || "0") || 0,
    });
    document.body.appendChild(container);

    const lateRef = { current: null as HTMLDivElement | null };
    const handle = createRef<VirtualRowListHandle>();
    const list = items(30, nextPrefix());
    const tree = () => (
      <VirtualRowList
        ref={handle}
        items={list}
        keyOf={(it) => it.id}
        scrollContainerRef={lateRef}
        rowAttrs={() => ({ "data-oh": "40", "data-testid": "row" })}
        renderItem={() => <span>row</span>}
      />
    );
    const { rerender } = render(tree(), { container });

    // Not attached yet: the request is accepted (armed), nothing positioned.
    expect(handle.current!.scrollToBottom()).toBe(true);
    expect(container.scrollTop).toBe(0);

    // The container appears: the next commit must honour the armed anchor.
    // (A fresh element per render — rerendering the SAME element reference
    // lets React bail out of the subtree and the effects never run.)
    lateRef.current = container;
    act(() => rerender(tree()));
    const max = container.scrollHeight - container.clientHeight;
    expect(max).toBeGreaterThan(0);
    expect(container.scrollTop).toBe(max);
  });

  it("adapter estimateSize is consulted for rows without a measurement", () => {
    const seen: number[] = [];
    const s = setup(items(50, nextPrefix()), {
      estimateSize: (_it, i) => {
        seen.push(i);
        return 100;
      },
    });
    // The virtualizer sizes the whole list through estimateSize on first
    // pass — the prop is wired, and total size is non-zero.
    expect(seen.length).toBeGreaterThan(0);
    const total = parseFloat((s.container.firstElementChild as HTMLElement).style.height);
    expect(total).toBeGreaterThan(0);
    void s;
  });
});

/* ---------------- persistent follow (followBottom) ---------------- */

/*
 * The agent-switch drift: a cold transcript keeps growing AFTER the one-shot
 * bottom-pin's deadline (async measurements settling, code highlighting,
 * doorbell window replacement), and a policy that only re-positions on a deps
 * change never moves again — the reader is left mid-pane. While the surface's
 * policy says the reader follows the tail, the shell rides EVERY commit to the
 * bottom. A genuine user scroll-up is silenced locally (the policy's own
 * release arrives one render later; the gap must not be spent fighting the
 * reader), and an explicit jump re-syncs the follow from the policy.
 */
describe("VirtualRowList followBottom", () => {
  const maxTop = (container: HTMLElement) => container.scrollHeight - container.clientHeight;

  it("rides every commit to the bottom while the policy follows — past any deadline", async () => {
    // Only performance.now is faked: the virtualizer's own scheduling stays real.
    vi.useFakeTimers({ toFake: ["performance"] });
    try {
      const prefix = nextPrefix();
      const s = setup(items(30, prefix), { followBottom: true });
      await s.settle();
      expect(maxTop(s.container)).toBeGreaterThan(0);
      expect(s.container.scrollTop).toBe(maxTop(s.container)); // the mount commit rides

      // Late growth WELL past the armed one-shot's 2s window: measurements
      // that settle after the deadline (the cold-cache agent switch) must keep
      // the tail-anchored reader at the bottom.
      vi.advanceTimersByTime(3000);
      s.commit(items(60, prefix));
      await s.settle();
      expect(s.container.scrollTop).toBe(maxTop(s.container));

      s.commit(items(90, prefix));
      await s.settle();
      expect(s.container.scrollTop).toBe(maxTop(s.container));
    } finally {
      vi.useRealTimers();
    }
  });

  it("a user scroll-up silences the follow locally even while the prop stays true", async () => {
    const prefix = nextPrefix();
    const s = setup(items(30, prefix), { followBottom: true });
    await s.settle();
    expect(s.container.scrollTop).toBe(maxTop(s.container));

    // The reader leaves. The controller's release lands one render later;
    // the shell must not re-pin underneath them in the meantime.
    s.scroll(0);
    await s.settle();
    expect(s.container.scrollTop).toBe(0); // the silence commit did not re-pin

    s.commit(items(60, prefix));
    await s.settle();
    expect(s.container.scrollTop).toBe(0); // late growth does not fight them
    s.commit(items(90, prefix));
    await s.settle();
    expect(s.container.scrollTop).toBe(0);
  });

  it("an explicit scrollToBottom re-syncs the follow from the policy", async () => {
    const prefix = nextPrefix();
    const s = setup(items(30, prefix), { followBottom: true });
    await s.settle();
    s.scroll(0); // locally silenced
    s.commit(items(60, prefix));
    await s.settle();
    expect(s.container.scrollTop).toBe(0);

    // The back-to-bottom affordance (or the delegate's jump): an explicit
    // jump re-arms AND re-syncs the persistent follow from the prop.
    act(() => {
      expect(s.handle.current!.scrollToBottom()).toBe(true);
    });
    await s.settle();
    expect(s.container.scrollTop).toBe(maxTop(s.container));

    vi.useFakeTimers({ toFake: ["performance"] });
    try {
      vi.advanceTimersByTime(3000); // past the one-shot's deadline
      s.commit(items(90, prefix));
      await s.settle();
      expect(s.container.scrollTop).toBe(maxTop(s.container)); // follow, not arm
    } finally {
      vi.useRealTimers();
    }
  });

  it("a hidden pane (viewport 0) renders no rows, not the whole transcript", async () => {
    const prefix = nextPrefix();
    const s = setup(items(500, prefix));
    await s.settle();
    expect(s.container.querySelectorAll("[data-testid=row]").length).toBeGreaterThan(0);
    // Collapse the viewport the way display:none does when the editor tab
    // takes the middle pane: the windowed branch must yield, and the old
    // all-rows fallback must NOT mount 500 bubbles into an invisible pane.
    Object.defineProperty(s.container, "clientHeight", { configurable: true, get: () => 0 });
    Object.defineProperty(s.container, "offsetHeight", { configurable: true, get: () => 0 });
    s.commit(items(500, prefix));
    await s.settle();
    expect(s.container.querySelectorAll("[data-testid=row]").length).toBe(0);
  });

  it("a clamped scroll with an up-to-date offset does not force scroll events", async () => {
    const prefix = nextPrefix();
    const s = setup(items(1, prefix)); // total size < viewport: every offset clamps
    await s.settle();
    const written: number[] = [];
    let st = 0;
    Object.defineProperty(s.container, "scrollTop", {
      configurable: true,
      get: () => st,
      set: (v: number) => {
        // Real browsers clamp; the jsdom slot does not, and an unclamped
        // negative would hide the clamped-toggle path this test pins.
        const max = Math.max(0, s.container.scrollHeight - s.container.clientHeight);
        st = Math.max(0, Math.min(v, max));
        written.push(st);
      },
    });
    act(() => {
      s.handle.current?.scrollToBottom();
      s.handle.current?.scrollToBottom();
    });
    // Every write lands on the clamped target (0). The old unconditional
    // +1/target toggle wrote a transient 1 to force a scroll event; each
    // forced event committed a re-render that scrolled again — the
    // hidden-pane commit ping-pong. No transient, no loop.
    expect(written.length).toBeGreaterThan(0);
    expect(written.every((v) => v === 0)).toBe(true);
  });

  it("without the prop the shell does NOT ride late growth (one-shot only)", async () => {
    const prefix = nextPrefix();
    const s = setup(items(30, prefix)); // no follow policy wired
    await s.settle();
    expect(maxTop(s.container)).toBeGreaterThan(0);
    expect(s.container.scrollTop).toBe(0); // nothing armed, nothing pinned
    s.commit(items(60, prefix));
    await s.settle();
    expect(s.container.scrollTop).toBe(0); // the pre-fix drift behaviour, contained
  });
});
