/**
 * VirtualRowList — the generic virtualized-row shell (chat-transcript
 * render-perf plan L2).
 *
 * Why this exists: the execution surface proved the mechanism works
 * (`VirtualMessageList`), but its props are welded to the exec data model
 * (adapter / MessageBlock / toolProgress / isThinking…), so each new
 * chat-like surface re-invented the list with a plain `.map` — and a long
 * transcript then re-renders every loaded row on every keystroke. The shell
 * extracts ONLY the reusable mechanism:
 *
 *   - viewport-only rendering via `useVirtualizer` (@tanstack/react-virtual);
 *   - measurement discipline: `measureElement` on mount + a per-element
 *     ResizeObserver re-measure for async content (markdown, images);
 *   - a module-level measured-height cache keyed by the adapter's item key,
 *     so estimates converge to real heights across remounts and re-opens;
 *   - bottom-pin convergence for `scrollToBottom` (a single jump cannot land
 *     on the bottom while never-measured rows above are under-estimated);
 *   - the WKWebView-safe `scrollToFn` (synchronous scrollTop assignment +
 *     forced scroll event) that `VirtualMessageList` had to learn the hard
 *     way;
 *   - an imperative handle with data-derived queries (first/last visible
 *     index/key, scrollToIndex/Key/Bottom/Top, isKeyInViewport);
 *   - directional prefetch (`rangeExtractor`): mount a larger band ahead of
 *     the scroll direction (and briefly after a cold head prepend) so
 *     estimate→measure converges off-screen — the web stand-in for
 *     RecyclerView pre-layout. Memory stays bounded by the mounted DOM band;
 *     the measured-height map is numbers only and is never cleared here.
 *
 * What the shell deliberately does NOT own:
 *   - row semantics — the adapter supplies `keyOf` / `renderItem` /
 *     `estimateSize` / per-row attrs;
 *   - store subscriptions, pagination triggers, follow-to-bottom policy —
 *     those live in the surface (`useStickToBottom`, `useScrollController`);
 *   - follow-on-append — Chat surfaces drive that through `followBottom`, not
 *     the virtualizer's `followOnAppend` (kept false here so the two never
 *     dual-follow). Prepend stability IS owned here via `anchorTo: "end"`,
 *     the same contract `transcriptScrollPolicy` gives the exec list — a
 *     scrollHeight-delta compensator in the surface must not also run, or the
 *     two fight and the reader drifts toward the tail.
 *
 * Session switching: the parent MUST key this component by the session
 * identity (same contract `VirtualMessageList` documents at its header) —
 * a fresh mount creates a fresh virtualizer with `scrollOffset = 0`;
 * otherwise the retained offset can exceed the new session's total size and
 * `getVirtualItems()` renders an empty list (white pane).
 */
import React, {
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
} from "react";
import { useVirtualizer, type Virtualizer } from "@tanstack/react-virtual";
import { TRANSCRIPT_SCROLL_END_THRESHOLD_PX } from "../chat/transcriptScrollPolicy";
import { decideBottomPin } from "./bottomAnchor";

/** Fallback row height when neither the measured cache nor the adapter's
 *  estimator has an opinion. Generous enough that a short chat row
 *  under-fills rather than over-fills the estimate; measurements correct it
 *  on first mount. */
const DEFAULT_ROW_HEIGHT_PX = 64;
/** Behind / idle half of the mount band (symmetric when not scrolling). */
const DEFAULT_OVERSCAN = 5;
/** Ahead half while scrolling — RecyclerView-style directional prefetch so
 *  cold rows mount and measure before they enter the viewport. */
const DEFAULT_PREFETCH_OVERSCAN = 12;
/** How long a `scrollToKey` request keeps re-centring while row measurements
 *  converge. Long enough for the commits that follow a window replacement,
 *  short enough that it never fights a reader who scrolls away. */
const KEY_PIN_MS = 600;

export type ScrollBiasDirection = "forward" | "backward";

/**
 * Asymmetric mount band: pad more rows in the scroll direction so estimate→
 * measure converges off-screen. Idle (`direction` null, no force) stays
 * symmetric on `range.overscan`. Exported for unit tests.
 */
export function directionalRangeExtractor(
  range: {
    startIndex: number;
    endIndex: number;
    overscan: number;
    count: number;
  },
  opts: {
    direction: ScrollBiasDirection | null;
    prefetch: number;
    forceBackward?: boolean;
  },
): number[] {
  const behind = range.overscan;
  const ahead = Math.max(behind, opts.prefetch);
  const bias: ScrollBiasDirection | null = opts.forceBackward
    ? "backward"
    : opts.direction;
  let startPad = behind;
  let endPad = behind;
  if (bias === "backward") {
    startPad = ahead;
    endPad = behind;
  } else if (bias === "forward") {
    startPad = behind;
    endPad = ahead;
  }
  if (range.count <= 0) return [];
  const start = Math.max(range.startIndex - startPad, 0);
  const end = Math.min(range.endIndex + endPad, range.count - 1);
  if (end < start) return [];
  const len = end - start + 1;
  const arr = new Array<number>(len);
  for (let i = 0; i < len; i++) arr[i] = start + i;
  return arr;
}

/** Bottom-pin tuning — the anchor re-pins on every commit until the layout
 *  settles (measurements land). MAX is a safety valve; the release rule
 *  lives in `bottomAnchor.ts`. */
const BOTTOM_PIN_MAX_MS = 2000;

// ResizeObserver instances per element. WeakMap so they're GC'd when the
// element is removed from the DOM (virtual list recycling).
const resizeObservers = new WeakMap<HTMLElement, ResizeObserver>();

/**
 * Shared scrollToFn for every virtualized surface (chat transcript included).
 * Synchronous scrollTop assignment (WKWebView's scrollTo can be async even
 * with behavior:"auto"), plus a clamped-target refresh.
 *
 * Force a scroll event ONLY when the element can actually scroll AND the
 * virtualizer's own offset is stale. An unconditional toggle fires two scroll
 * events on every clamped call; each event commits a re-render whose follow
 * logic calls scrollToFn again, clamped again — a sync commit ping-pong that
 * re-rendered the whole visible window hundreds of times per task (the 23s
 * stall). A hidden pane never delivers scroll events at all, so forcing there
 * loops forever; an up-to-date offset has nothing to refresh. Either way: no
 * force. One implementation, so a fix here reaches every caller.
 */
/**
 * Marks the virtualizer's sizer inside the scrollport. `clampedScrollToFn`
 * finds it so a prepend's end-anchor write can sync `style.height` to
 * `getTotalSize()` BEFORE assigning `scrollTop` — see `syncSizerToTotal`.
 */
export const VIRTUAL_SIZER_ATTR = "data-acowork-virtual-sizer";

/** One pending "land the overshot target" retry per scroll element. A second
 *  clamped request while one is in flight replaces the intended target (same
 *  frame's layout race), so it joins the pending frame instead of queueing
 *  another — the retry can never loop. */
const endRetries = new WeakMap<
  HTMLElement,
  { id: number; raf: boolean; intended: number; armedAt: number }
>();

/**
 * With `directDomUpdates`, react-virtual applies the sizer's pixel size in a
 * layout effect that runs AFTER `_willUpdate`'s scroll write. A prepend's
 * end-anchor target then clamps against the pre-prepend `scrollHeight`, and
 * the next-frame settle is a visible hitch on every `loadOlder`. Push the
 * virtualizer's already-known total into the sizer before reading max /
 * writing scrollTop so the browser can honour the intended offset in-frame.
 */
function syncSizerToTotal<TScrollElement extends HTMLElement, TItemElement extends Element>(
  element: HTMLElement,
  instance: Virtualizer<TScrollElement, TItemElement>,
): void {
  const total = instance.getTotalSize();
  if (!Number.isFinite(total) || total < 0) return;
  const sizer = element.querySelector<HTMLElement>(`[${VIRTUAL_SIZER_ATTR}]`);
  if (!sizer) return;
  const prop = instance.options.horizontal ? "width" : "height";
  const next = `${total}px`;
  if (sizer.style[prop] !== next) sizer.style[prop] = next;
}

/**
 * Schedule (once) a write of `intended` (clamped to the live max) on the next
 * frame. Safety net for any remaining sizer lag after `syncSizerToTotal`.
 * Lands on `min(intended, max)` — never blindly on `max` (that yanked
 * mid-list end-anchor prepends to the tail). Skip if the reader left.
 */
function settleOvershoot(
  element: HTMLElement,
  axis: "scrollLeft" | "scrollTop",
  intended: number,
): void {
  const armedAt = element[axis] as number;
  const pending = endRetries.get(element);
  if (pending !== undefined) {
    // Same-frame repeat: keep the latest intended, keep the original arm.
    pending.intended = intended;
    return;
  }
  const run = () => {
    const slot = endRetries.get(element);
    endRetries.delete(element);
    if (!slot) return;
    const max = Math.max(
      0,
      axis === "scrollTop"
        ? element.scrollHeight - element.clientHeight
        : element.scrollWidth - element.clientWidth,
    );
    const current = element[axis] as number;
    // Left the armed spot (a real scroll-up). Threshold matches the
    // transcript's end noise band.
    if (current < slot.armedAt - TRANSCRIPT_SCROLL_END_THRESHOLD_PX) return;
    element[axis] = Math.min(slot.intended, max);
  };
  const raf = typeof requestAnimationFrame === "function";
  const id = raf ? requestAnimationFrame(run) : Number(setTimeout(run, 0));
  endRetries.set(element, { id, raf, intended, armedAt });
}

/** A write that the DOM can honour cancels any pending overshoot-retry: the
 *  reader may have scrolled away in that frame, and the retry must never
 *  yank them. */
function cancelSettleOvershoot(element: HTMLElement): void {
  const pending = endRetries.get(element);
  if (pending === undefined) return;
  endRetries.delete(element);
  if (pending.raf && typeof cancelAnimationFrame === "function") {
    cancelAnimationFrame(pending.id);
  } else {
    clearTimeout(pending.id);
  }
}

export function clampedScrollToFn<TScrollElement extends HTMLElement, TItemElement extends Element>(
  offset: number,
  options: { adjustments?: number; behavior?: ScrollBehavior },
  instance: Virtualizer<TScrollElement, TItemElement>,
): void {
  const element = instance.scrollElement;
  if (!element) return;
  const target = offset + (options.adjustments ?? 0);
  if (options.behavior === "smooth") {
    element.scrollTo({
      [instance.options.horizontal ? "left" : "top"]: target,
      behavior: "smooth",
    });
    return;
  }
  // Sizer first — otherwise a prepend end-anchor clamps to the stale max and
  // the settle-overshoot frame is a hitch (see syncSizerToTotal).
  syncSizerToTotal(element, instance);
  const axis = instance.options.horizontal ? "scrollLeft" : "scrollTop";
  const current = element[axis] as number;
  const maxOffset = instance.options.horizontal
    ? element.scrollWidth - element.clientWidth
    : element.scrollHeight - element.clientHeight;
  element[axis] = target;
  const canScroll = instance.options.horizontal
    ? element.scrollWidth > element.clientWidth
    : element.scrollHeight > element.clientHeight;
  if (
    canScroll &&
    element[axis] === current &&
    target === current &&
    instance.scrollOffset !== target
  ) {
    element[axis] = current + 1;
    element[axis] = target;
  }
  // A target PAST the end is not an error, it is a race the DOM loses: the
  // measurement that produced this target and the commit that applies it are
  // the same commit, and the sizer may not yet reflect the new total (end-
  // anchor prepends and bottom-pin growth both hit this). The write is
  // clamped, and a clamped write fires no scroll event — so the virtualizer's
  // own `scrollOffset` keeps the pre-growth value and its `scrollAdjustments`
  // accumulator keeps the pre-growth deltas.
  //
  // Landing the *intended* offset one frame later (clamped to the live max)
  // breaks that chain. Always settling to `max` was wrong: a mid-list end-
  // anchor prepend that overshot a stale max then got yanked to the tail.
  if (target > maxOffset) {
    settleOvershoot(element, axis, target);
  } else {
    cancelSettleOvershoot(element);
  }
}

// Module-level measured-height cache, keyed by the adapter's item key.
// Once an item has been in view, its real height is preserved across
// re-mounts (recycling) and re-opens of the same window — the same trick
// `blockHeightEstimator.ts` performs for exec blocks, generalized. Keys
// must be session-qualified by the adapter (e.g. `${sessionId}:${seq}`) so
// two sessions never share a height. Never cleared: bounded by the union
// of windows opened in the page lifetime (~MB worst case).
const measuredHeights = new Map<string, number>();

export interface VirtualRowListHandle {
  /** Index (into `items`) of the first row currently visible, or null while
   *  the virtualizer has no measured layout (immediately after mount). */
  getFirstVisibleIndex: () => number | null;
  /** `keyOf` of the first visible row, or null. Stable across re-renders. */
  getFirstVisibleKey: () => string | null;
  /** Index of the last row currently visible, or null. */
  getLastVisibleIndex: () => number | null;
  /** True when the row with this key is within the rendered window. Lets a
   *  surface gate per-row work (e.g. streaming refresh) on actual visibility. */
  isKeyInViewport: (key: string) => boolean;
  /** Jump to the last row and arm the bottom-pin convergence. Arms even when
   *  the virtualizer has not attached its scroll element yet (the late-ref
   *  window right after a session-switch remount): the pin effect reads the
   *  surface's container ref directly and rides every commit until the
   *  element exists and measurements settle, so an armed request is honoured
   *  without a caller-side retry loop. Returns false only on zero items. */
  scrollToBottom: () => boolean;
  /** Jump to the first row (align: start). No-op on zero items. */
  scrollToTop: () => void;
  /** Jump to an index (default align: start). */
  scrollToIndex: (index: number, align?: "start" | "center" | "end") => void;
  /** Jump to the row whose `keyOf` matches. Returns true only when the row
   *  is present AND the virtualizer has a scroll element (a false return
   *  means the viewport did NOT move — do not treat the pane as positioned). */
  scrollToKey: (key: string, align?: "start" | "center" | "end") => boolean;
}

export interface VirtualRowListProps<T> {
  items: readonly T[];
  /** Stable, session-qualified identity for one row. Feeds the virtualizer's
   *  measurement cache AND the measured-height cache. */
  keyOf: (item: T, index: number) => string;
  /** Row content. The shell owns the positioned wrapper; this returns what
   *  goes inside it. */
  renderItem: (item: T, index: number) => React.ReactNode;
  /** Height estimate for a never-measured row. Omit for the fixed default;
   *  `measureElement` corrects it on first mount either way. */
  estimateSize?: (item: T, index: number, containerWidth: number) => number;
  /** Behind / idle overscan (both sides when not scrolling). Default 5. */
  overscan?: number;
  /** Ahead overscan while scrolling (and during cold-prepend warm-up).
   *  Default 12. Memory bound stays on the mounted DOM band, not the height
   *  cache. */
  prefetchOverscan?: number;
  gap?: number;
  /** The scroll container (owned by the surface — same element the follow
   *  controller binds). */
  scrollContainerRef: React.RefObject<HTMLElement | null>;
  /** Extra attributes for the positioned wrapper (e.g. `data-seq` so
   *  locate-and-flash can query mounted rows). */
  rowAttrs?: (item: T, index: number) => Record<string, string | number>;
  /** Extra classes for the positioned wrapper (e.g. a locate tint). */
  rowClassName?: (item: T, index: number) => string | undefined;
  /** Extra inline styles for the positioned wrapper (merged over the
   *  position/transform the shell owns). */
  rowStyle?: (item: T, index: number) => React.CSSProperties | undefined;
  /** Persistent follow (render-perf L2 seam, agent-switch drift): while the
   *  surface's follow POLICY says the reader is at the tail, every commit
   *  re-pins the bottom — no deadline. A single armed jump (`scrollToBottom`)
   *  only rides the commits around itself; a virtualized pane keeps growing
   *  afterwards (cold measurements landing, async row content, window
   *  replacement), and a reader who never left the tail must ride all of it.
   *  The surface drives this from `useStickToBottom().atBottom`; a genuine
   *  user scroll-up is silenced locally (see `userLeftRef`) until the policy
   *  re-arms, so this never fights the reader. */
  followBottom?: boolean;
  /** React 19 ref-as-prop: the imperative handle (visible-range queries,
   *  scroll actions). */
  ref?: React.Ref<VirtualRowListHandle>;
}

export function VirtualRowList<T>({
  items,
  keyOf,
  renderItem,
  estimateSize,
  overscan = DEFAULT_OVERSCAN,
  prefetchOverscan = DEFAULT_PREFETCH_OVERSCAN,
  gap = 4,
  scrollContainerRef,
  rowAttrs,
  rowClassName,
  rowStyle,
  followBottom,
  ref,
}: VirtualRowListProps<T>) {
  // Latest-value refs: every callback below is created once and must read the
  // current items/props without re-creating the virtualizer's closures.
  const itemsRef = useRef(items);
  itemsRef.current = items;
  const keyOfRef = useRef(keyOf);
  keyOfRef.current = keyOf;
  const prefetchOverscanRef = useRef(prefetchOverscan);
  prefetchOverscanRef.current = prefetchOverscan;

  // Directional prefetch + cold-prepend warm-up. `rangeExtractor` is stable
  // and reads these; the virtualizer instance holds live scrollDirection.
  const virtualizerRef = useRef<Virtualizer<HTMLElement, HTMLElement> | null>(
    null,
  );
  const warmBackwardRef = useRef(false);
  const warmClearPendingRef = useRef(false);
  const prevHeadKeyRef = useRef<string | null>(null);
  const prevCountRef = useRef(0);
  // Detect a head prepend (loadOlder): count grew and the first key changed.
  // Force backward-biased mount for this commit so the adjacent cold band
  // measures before the reader reaches it; clear after one frame.
  {
    const headKey =
      items.length > 0 ? keyOf(items[0], 0) : null;
    const grew = items.length > prevCountRef.current;
    const headChanged =
      headKey !== null && headKey !== prevHeadKeyRef.current;
    if (grew && headChanged && prevCountRef.current > 0) {
      warmBackwardRef.current = true;
      warmClearPendingRef.current = true;
    } else if (items.length === 0) {
      warmBackwardRef.current = false;
      warmClearPendingRef.current = false;
    }
    prevHeadKeyRef.current = headKey;
    prevCountRef.current = items.length;
  }

  // Persistent-follow refs (see `followBottom` on the props). `followActive`
  // is the prop mirrored into a ref the pin effect reads; it goes false
  // locally when a real user scroll-up is detected (the policy's own release
  // arrives one render later — the gap must not be spent fighting the
  // reader) and true again when the prop re-arms.
  const followActiveRef = useRef(followBottom ?? false);
  const prevFollowPropRef = useRef(followBottom ?? false);

  // ── Container width (self-measured) ──────────────────────────────
  // Copied from VirtualMessageList: setState in useLayoutEffect flushes
  // before paint, so estimateSize sees the real width on the first measured
  // pass without flushSync or rAF.
  const [containerWidth, setContainerWidth] = useState(0);
  // Scroll element identity, captured once the parent's ref populates. Keying
  // the ResizeObserver on it builds the observer ONCE per element, not on every
  // commit; identity-stable so the same node never re-renders.
  const [scrollEl, setScrollEl] = useState<HTMLElement | null>(null);
  // deps-less-ok: identity-stable late-ref capture (setScrollEl bails on same
  // node) + first-paint width read; no feedback — the RO below owns later changes.
  useLayoutEffect(() => {
    const el = scrollContainerRef.current;
    setScrollEl((prev) => (prev === el ? prev : el));
    if (el && el.clientWidth > 0) {
      setContainerWidth((prev) => {
        const w = el.clientWidth;
        return prev === w ? prev : w;
      });
    }
  });
  // ONE width source (clientWidth, same as the layout effect) — contentRect.width
  // excludes padding and is fractional, mixing the two ping-ponged every frame.
  useEffect(() => {
    if (!scrollEl) return;
    const ro = new ResizeObserver(() => {
      const w = scrollEl.clientWidth;
      setContainerWidth((prev) => (prev === w ? prev : w));
    });
    ro.observe(scrollEl);
    return () => ro.disconnect();
  }, [scrollEl]);
  const containerWidthRef = useRef(containerWidth);
  containerWidthRef.current = containerWidth;

  // ── estimateSize: measured cache → frozen estimate → adapter → default ──
  // The FIRST estimate a key gets is frozen for the life of the mount. The
  // adapter's estimate is derived from live content (a run block's rounds, a
  // streaming body), and virtual-core only re-asks on a re-render: an unmounted
  // row above the viewport whose estimate grows would then shift every row
  // below it with NO resizeItem behind it, i.e. no compensation — the reader's
  // transcript slides down and they land on earlier messages (measured: exactly
  // the estimate's delta, 200px for one 60→260 row). A key's size may only
  // change through a real measurement, which is compensated.
  // ponytail: never cleared, like `measuredHeights` — bounded by the distinct
  // keys one mount estimates (a loaded window).
  const estimatedSizesRef = useRef(new Map<string, number>());
  const estimate = useCallback(
    (index: number) => {
      const item = itemsRef.current[index];
      if (item === undefined) return DEFAULT_ROW_HEIGHT_PX;
      const key = keyOfRef.current(item, index);
      const measured = measuredHeights.get(key);
      if (measured !== undefined) return measured;
      const frozen = estimatedSizesRef.current.get(key);
      if (frozen !== undefined) return frozen;
      const est = estimateSize?.(item, index, containerWidthRef.current);
      const size = est !== undefined && est > 0 ? est : DEFAULT_ROW_HEIGHT_PX;
      estimatedSizesRef.current.set(key, size);
      return size;
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [estimateSize],
  );

  // Stable extractor: reads live scrollDirection + warm flag from refs so a
  // scroll does not rebuild virtualizer options. Ahead pad = prefetchOverscan
  // in the scroll direction; behind / idle stays on `overscan`.
  const rangeExtractor = useCallback(
    (range: {
      startIndex: number;
      endIndex: number;
      overscan: number;
      count: number;
    }) =>
      directionalRangeExtractor(range, {
        direction: virtualizerRef.current?.scrollDirection ?? null,
        prefetch: prefetchOverscanRef.current,
        forceBackward: warmBackwardRef.current,
      }),
    [],
  );

  // Bottom-pin state, declared here because the virtualizer's `onChange`
  // below reads it (a size change commits nothing, so the effect further
  // down cannot be the only rider).
  const pinToBottomRef = useRef(false);
  const lastPinTopRef = useRef(0);
  const pinDeadlineRef = useRef(0);

  /** Put the tail back in view if anything is still riding the bottom. */
  const pinToBottomNow = useCallback(() => {
    const riding = pinToBottomRef.current || followActiveRef.current;
    if (!riding) return;
    const el = scrollContainerRef.current;
    if (!el) return;
    if (!followActiveRef.current && performance.now() > pinDeadlineRef.current) {
      pinToBottomRef.current = false;
      return;
    }
    const max = el.scrollHeight - el.clientHeight;
    // See ./bottomAnchor.ts: a layout shrink clamps scrollTop too, and must
    // not be mistaken for the user scrolling away.
    if (
      decideBottomPin({ scrollTop: el.scrollTop, max, lastPinTop: lastPinTopRef.current }) ===
      "disarm"
    ) {
      pinToBottomRef.current = false;
      // The reader took over. The policy's own release lands one render
      // later (its scroll listener is on the same element); until then the
      // follow must not re-pin underneath them — silence until the prop
      // re-arms or an explicit jump clears it.
      followActiveRef.current = false;
      return;
    }
    el.scrollTop = max;
    lastPinTopRef.current = max;
  }, [scrollContainerRef]);

  /** Coalesced "re-pin on the next frame" — the `onChange` rider below. */
  const pinFrameRef = useRef(0);
  const schedulePinToBottom = useCallback(() => {
    if (pinFrameRef.current) return;
    pinFrameRef.current = requestAnimationFrame(() => {
      pinFrameRef.current = 0;
      pinToBottomNow();
    });
  }, [pinToBottomNow]);
  // A pending frame must not outlive the shell.
  useEffect(() => () => cancelAnimationFrame(pinFrameRef.current), []);

  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => scrollContainerRef.current,
    estimateSize: estimate,
    overscan,
    rangeExtractor,
    gap,
    initialOffset: 0,
    // Reverse-feed end anchor — same contract as `transcriptScrollPolicy`:
    // a prepend keeps the visible item in place inside `setOptions`, so the
    // surface must NOT also apply a scrollHeight-delta compensator (that was
    // the group-chat "page up, then yanked to bottom" bug). Follow stays with
    // `followBottom` below; `followOnAppend` stays false so the two never
    // dual-follow.
    anchorTo: "end",
    followOnAppend: false,
    scrollEndThreshold: TRANSCRIPT_SCROLL_END_THRESHOLD_PX,
    // Viewport measurement fallback (render-perf L2). The library's default
    // observer reads offsetWidth/offsetHeight, which are 0 in environments
    // without layout (jsdom) — scrollRect then pins viewportSize to 0 and the
    // range stays empty (white pane). Fall back to clientWidth/clientHeight,
    // which layout-less test setups mock directly. In real browsers the
    // primary path always yields a positive size, so behavior is unchanged.
    observeElementRect: (
      instance: Virtualizer<HTMLElement, HTMLElement>,
      cb: (rect: { width: number; height: number }) => void,
    ) => {
      const el = instance.scrollElement;
      if (!el) return () => {};
      const read = () => {
        cb({
          width: el.offsetWidth || el.clientWidth,
          height: el.offsetHeight || el.clientHeight,
        });
      };
      read();
      if (typeof ResizeObserver === "undefined") return () => {};
      const ro = new ResizeObserver(read);
      ro.observe(el, { box: "border-box" });
      return () => ro.disconnect();
    },
    // Positions and the sizer's height are written STRAIGHT TO THE DOM, inside
    // the notification that reported the new measurements. Why: a height that
    // lands after mount — a folded answer clamping to its ten-line ceiling, an
    // image decoding, markdown settling — reaches us through a ResizeObserver,
    // and a measurement notification is non-sync, so the re-render it asks for
    // is scheduled rather than flushed. React then paints the frame with the
    // row's NEW height and the NEXT rows' OLD offsets, and corrects on the
    // following frame: the one-frame jump the reader reports as "it flashes".
    // With this flag the library repositions the mounted rows (and resizes the
    // sizer) in the same layout pass, before paint.
    //
    // The two obligations it puts on the render below:
    //   - the sizer div takes `virtualizer.containerRef` and sets no height;
    //   - a row keeps `position:absolute` + `top/left:0` and must NOT write its
    //     own main-axis position (no `transform`/`top` in `rowStyle`).
    directDomUpdates: true,
    // A measurement notification is the ONLY signal some size changes ever
    // give: with direct DOM updates the row positions and the sizer height
    // are written in place, and the re-render react-virtual asks for is
    // skipped whenever the scroll state and the visible range are unchanged.
    // The bottom-pin effect therefore never ran for them, and a reader the
    // pane was following was left short of the tail after the last row
    // settled — measured on a fresh session's first rows: `scrollTop` 65
    // against a max of 259, i.e. "a new session cannot find its own bottom".
    // Next frame, not inside the notification: the library's own
    // `applyScrollAdjustment` reads its INTERNAL offset, which only catches
    // up with a direct `scrollTop` write when the browser delivers the scroll
    // event — so a pin written in the same task as a measurement was undone
    // by the next adjustment (reproduced: pin 1636, then an adjustment from a
    // stale 0). One frame later the offset is real again.
    onChange: schedulePinToBottom,
    // Content-stable keys so the internal measurement cache survives
    // prepend/append (index keys shift every measurement on a prepend).
    getItemKey: (index: number) => {
      const item = itemsRef.current[index];
      return item === undefined ? index : keyOfRef.current(item, index);
    },
    // Always read the DOM. The library default returns itemSizeCache when
    // called without a ResizeObserver entry (our RO path), so a cold row's
    // first measure stuck forever and markdown/image growth never produced
    // a delta for shouldAdjust — the "new messages hitch, revisited ones
    // don't" report. Same contract as VirtualMessageList.
    //
    // A ZERO offsetHeight is never a row's real answer: it is a row measured
    // while it has no layout yet (pane swap, first paint, a collapsed
    // ancestor). Storing it gives the row a 0px slot — the next row is placed
    // on top of it ("messages stacked over each other") and the sizer ends up
    // short, so the tail is unreachable. Observed live: `slot=0 real=120` on
    // the last row of a fresh session. Fall back to the row's known height
    // instead; the ResizeObserver re-measures the moment it really lays out.
    measureElement: (el: HTMLElement) => {
      const h = el.offsetHeight;
      if (h > 0) return h;
      const idx = Number(el.dataset.index);
      return Number.isFinite(idx) && idx >= 0 ? estimate(idx) : 0;
    },
    // WKWebView fix (inherited from VirtualMessageList): synchronous
    // scrollTop assignment instead of element.scrollTo(), which can resolve
    // asynchronously on macOS and delay the scroll event. When the position
    // does not actually change (already clamped), toggle to force a scroll
    // event — otherwise the virtualizer's internal scrollOffset stays stale.
    scrollToFn: clampedScrollToFn,
  });
  virtualizerRef.current = virtualizer;
  // The library's post-jump scroll chase is deleted here, not configured: any
  // `scrollToIndex` arms a private `scrollState` that `reconcileScroll`
  // re-targets every animation frame for up to 5 s, blind to the reader — once
  // they scroll away, the next estimate→measure delta re-issues the jump
  // target and drags them back (the "continuous scroll in one direction still
  // jumps" report: scrollToBottom, then scroll up, one yank to the tail per
  // delta). Convergence is the shell's own bounded job (`pinToBottomRef` rides
  // every commit, `keyPinRef` re-issues the key jump), so this is a second,
  // unbounded competitor for the same scrollTop. `scrollState` itself must
  // stay set: the library gates measure-element-during-scroll on it.
  // (`reconcileScroll` is private in the published types — same narrow cast
  // `shouldAdjustScrollPositionOnItemSizeChange` below already uses.)
  (virtualizer as unknown as { reconcileScroll: () => void }).reconcileScroll = () => {};

  // Cold-prepend warm-up: one frame of forced backward bias, then drop so
  // idle / directional scroll owns the band again (plan: clear after one
  // scroll frame or once measured — rAF is the frame boundary).
  useLayoutEffect(() => {
    if (!warmClearPendingRef.current) return;
    warmClearPendingRef.current = false;
    const id = requestAnimationFrame(() => {
      warmBackwardRef.current = false;
    });
    return () => cancelAnimationFrame(id);
  });

  // Instance property (not an option). virtual-core skips above-viewport
  // RE-measures while scrollDirection is "backward" to avoid fighting a
  // wheel-up — but that is exactly when a cold loadOlder page's markdown /
  // images settle after the first measureElement, and the transcript hitch
  // lands. Already-shown rows are fine (module `measuredHeights` cache):
  // only converging sizes need forced compensation. Once the cache has the
  // key and the delta is noise, keep the library default.
  virtualizer.shouldAdjustScrollPositionOnItemSizeChange = (
    item,
    delta,
    instance,
  ) => {
    const scrollOffset = instance.scrollOffset ?? 0;
    const adjustments =
      (instance as unknown as { scrollAdjustments: number }).scrollAdjustments ??
      0;
    if (item.start >= scrollOffset + adjustments) return false;
    const cached = measuredHeights.get(String(item.key));
    if (cached === undefined || Math.abs(delta) > 2) return true;
    return (
      !instance.itemSizeCache.has(item.key) ||
      instance.scrollDirection !== "backward"
    );
  };

  // ── Late-ref self-heal ───────────────────────────────────────────
  // React attaches the parent's scroll-container ref AFTER this child's
  // layout effects run (verified on React 19 + testing-library: refs are
  // attached in the parent's layout phase, passive effects run after it).
  // The virtualizer discovers its scroll element during render/effect
  // passes only, so the first commit can miss it and nothing re-checks —
  // leaving an empty range (white pane). The passive effect below bumps
  // exactly one re-render per element identity so _willUpdate re-runs with
  // the ref populated; the guard prevents any loop.
  const [, remeasure] = useReducer((n: number) => n + 1, 0);
  const attachedForEl = useRef<HTMLElement | null>(null);
  // deps-less-ok: late-ref self-heal, guarded by attachedForEl — bumps exactly
  // once per element identity, never loops.
  useEffect(() => {
    const el = scrollContainerRef.current;
    if (el && !virtualizer.scrollElement && attachedForEl.current !== el) {
      attachedForEl.current = el;
      remeasure();
    }
  });

  // ── measureElement + ResizeObserver discipline ───────────────────
  // measureElement fires on mount, but async content (images, code
  // highlighting) changes height AFTER mount; a per-element ResizeObserver
  // re-measures when the row actually settles, so totalSize converges
  // instead of jumping.
  const measureElementRef = useRef<((el: HTMLElement | null) => void) | null>(null);
  measureElementRef.current = virtualizer.measureElement;

  /**
   * Wraps virtualizer.measureElement to catch NotAllowedError from
   * @tanstack/virtual-core's internal ResizeObserver: in WKWebView (Tauri),
   * observing a recycled element can throw — harmless (the measurement is
   * moot), but it surfaces as console "ERR – NotAllowedError".
   */
  const safeMeasureElement = useCallback((el: HTMLElement | null) => {
    const fn = measureElementRef.current;
    if (!fn) return;
    try {
      fn(el);
    } catch (e) {
      if (e instanceof DOMException && e.name === "NotAllowedError") return;
      throw e;
    }
  }, []);

  const measureRef = useCallback((el: HTMLElement | null) => {
    safeMeasureElement(el);
    if (!el) return;
    const record = () => {
      const idxAttr = el.dataset.index;
      if (idxAttr === undefined) return;
      const idx = parseInt(idxAttr, 10);
      const item = itemsRef.current[idx];
      if (item === undefined) return;
      const h = el.offsetHeight;
      if (h > 0) measuredHeights.set(keyOfRef.current(item, idx), h);
    };
    record();
    if (resizeObservers.has(el)) return;
    const ro = new ResizeObserver(() => {
      safeMeasureElement(el);
      record();
    });
    ro.observe(el);
    resizeObservers.set(el, ro);
  }, [safeMeasureElement]);

  // ── Bottom-pin convergence (event-driven) ────────────────────────
  // Two riders share this effect:
  //   - the armed one-shot from `scrollToBottom` (deadline-capped): rides the
  //     commits around an explicit jump while estimates converge;
  //   - the persistent follow (`followActiveRef`, policy-driven): rides EVERY
  //     commit while the reader is following — late measurements, async row
  //     growth and window replacement all keep a tail-anchored reader at the
  //     bottom, which is what the one-shot could not promise past its
  //     deadline (the agent-switch drift).
  // Both stay silent the moment a genuine user scroll-up is seen: the pane
  // did NOT shrink yet the offset moved up by more than the release band —
  // see ./bottomAnchor.ts for why a shrink clamp must not count as intent.
  // Mirror the follow prop into the ref the pin effect reads. Declared after the
  // refs it touches, but still during render: React runs this before the
  // layout effect below, so a release takes effect in the same commit.
  if ((followBottom ?? false) !== prevFollowPropRef.current) {
    prevFollowPropRef.current = followBottom ?? false;
    followActiveRef.current = followBottom ?? false;
    // A released follow must not leave the one-shot bottom anchor armed: it
    // would spend one more commit writing the pane back to the bottom — after
    // a locate has just centred the row — and its scroll echo then re-claims
    // the follow it was released from.
    if (!followActiveRef.current) pinToBottomRef.current = false;
  }
  useLayoutEffect(() => {
    pinToBottomNow();
  });

  // A key-scroll request that rides the commits after it, exactly like the
  // bottom anchor above. `scrollToIndex` on a JUST-REPLACED window computes the
  // offset from estimated row heights; the rows then measure in, the estimates
  // shrink, and the offset lands past the row (the locate "loaded the page but
  // not the row" on the first click, and worked on the second because the
  // window was already there and measured). Re-running the same scroll on each
  // commit converges instead of betting on one estimate.
  const keyPinRef = useRef<{
    key: string;
    align: "start" | "center" | "end";
    deadline: number;
  } | null>(null);
  // ── Key-scroll convergence ───────────────────────────────────────
  // ponytail: bounded re-scroll (<= KEY_PIN_MS) rather than solving for the
  // converged height analytically. Ceiling: a row that measures in slower than
  // the deadline can still land off-centre; upgrade path is the library's
  // `shouldAdjustScrollPositionOnItemSizeChange`, which needs the target index
  // to be its own state.
  useLayoutEffect(() => {
    const req = keyPinRef.current;
    if (!req) return;
    const idx = itemsRef.current.findIndex((it, i) => keyOfRef.current(it, i) === req.key);
    if (idx < 0) {
      keyPinRef.current = null;
      return;
    }
    // Re-issue on EVERY commit until the deadline. No "already in view" exit:
    // the row is routinely in view on the commit right after a window
    // replacement and is pushed back out ~100 ms later when the rows above it
    // measure in taller than their estimate (markdown/code rows grow after
    // paint). Only the deadline ends the chase.
    if (performance.now() > req.deadline) {
      keyPinRef.current = null;
      return;
    }
    virtualizer.scrollToIndex(idx, { align: req.align });
  });

  // ── Imperative handle ────────────────────────────────────────────
  // Data-derived queries only — no scrollTop pixel guessing.
  useImperativeHandle(
    ref,
    () => ({
      getFirstVisibleIndex: () => {
        const vis = virtualizer.getVirtualItems();
        return vis.length > 0 ? vis[0].index : null;
      },
      getFirstVisibleKey: () => {
        const vis = virtualizer.getVirtualItems();
        if (vis.length === 0) return null;
        const item = itemsRef.current[vis[0].index];
        return item === undefined ? null : keyOfRef.current(item, vis[0].index);
      },
      getLastVisibleIndex: () => {
        const vis = virtualizer.getVirtualItems();
        return vis.length > 0 ? vis[vis.length - 1].index : null;
      },
      isKeyInViewport: (key: string) => {
        const vis = virtualizer.getVirtualItems();
        if (vis.length === 0) return false;
        const idx = itemsRef.current.findIndex(
          (it, i) => keyOfRef.current(it, i) === key,
        );
        if (idx < 0) return false;
        return idx >= vis[0].index && idx <= vis[vis.length - 1].index;
      },
      scrollToBottom: () => {
        const count = virtualizer.options.count;
        if (count === 0) {
          return false;
        }
        // Arm the convergence anchor FIRST, before the attach check: a
        // session-switch refresh calls this from the surface's layout effect,
        // which can run while the virtualizer has not discovered its scroll
        // element yet (the late-ref window). The pin effect reads the
        // surface's scrollContainerRef directly and re-pins on every commit,
        // and the self-heal bump guarantees a commit once the element appears
        // — so an armed request lands without any caller-side retry.
        pinToBottomRef.current = true;
        pinDeadlineRef.current = performance.now() + BOTTOM_PIN_MAX_MS;
        // An explicit jump re-syncs the follow with the policy: the local
        // silence (set when a user scroll-up was detected) is over — the
        // reader asked to be at the bottom.
        followActiveRef.current = prevFollowPropRef.current;
        const el = virtualizer.scrollElement;
        if (!el) {
          lastPinTopRef.current = 0;
          return true;
        }
        // Mount the last item first; the resulting DOM growth is asynchronous
        // (scroll → re-evaluate → commit → ResizeObserver measures →
        // scrollHeight grows again). The armed anchor below rides the bottom
        // through those rounds instead of stopping at the first estimate.
        virtualizer.scrollToIndex(count - 1, { align: "end" });
        lastPinTopRef.current = el.scrollHeight - el.clientHeight;
        el.scrollTop = lastPinTopRef.current;
        return true;
      },
      scrollToTop: () => {
        const count = virtualizer.options.count;
        if (count === 0) return;
        // No scroll-element guard: nothing reports back, and every caller
        // that needs to know whether the viewport moved goes through
        // scrollToBottom / scrollToKey (both return booleans).
        virtualizer.scrollToIndex(0, { align: "start" });
      },
      scrollToIndex: (index: number, align: "start" | "center" | "end" = "start") => {
        const count = virtualizer.options.count;
        if (count === 0) return;
        const clamped = Math.max(0, Math.min(index, count - 1));
        virtualizer.scrollToIndex(clamped, { align });
      },
      scrollToKey: (key: string, align: "start" | "center" | "end" = "start") => {
        const idx = itemsRef.current.findIndex(
          (it, i) => keyOfRef.current(it, i) === key,
        );
        // False only means "this key is not in the loaded items". A late-ref
        // window (scroll element not attached yet) is NOT a miss — arm the
        // key pin first, same contract as `scrollToBottom`, so locate does
        // not clear its stamp and the pin effect lands once the element
        // appears.
        //
        // Ceiling: the pin lives KEY_PIN_MS from THIS call, so an element that
        // attaches later than that returns true and then lands nothing (the
        // same bound `BOTTOM_PIN_MAX_MS` puts on the bottom anchor). A hidden
        // pane that stays detached past it is a locate the reader has to
        // re-issue, never a stuck scroll.
        if (idx < 0) return false;
        keyPinRef.current = { key, align, deadline: performance.now() + KEY_PIN_MS };
        if (!virtualizer.scrollElement) return true;
        virtualizer.scrollToIndex(idx, { align });
        return true;
      },
    }),
    [virtualizer, items],
  );

  // ── Render ───────────────────────────────────────────────────────
  // Three states:
  //   1. scroll container not yet attached (first commit — the parent's
  //      ref lags this child's effects, see Late-ref self-heal): render
  //      the sizing pane only. One frame of no rows, then the bump
  //      re-renders virtualized. Cheaper than mounting the whole
  //      transcript on the first paint of a huge session.
  //   2. container attached but viewport measures 0 (a hidden pane — the
  //      editor tab takes the middle, display:none chat): render NO rows.
  //      The old all-rows fallback mounted the entire transcript (thousands
  //      of markdown bubbles) into an invisible pane on every layout change
  //      and re-committed it on each pointermove — a 23s main-thread stall.
  //      A hidden pane has nothing to paint; when it becomes visible the
  //      ResizeObserver / late-ref bump re-renders the windowed branch.
  //      Layout-less test setups mock clientHeight > 0, so they stay on
  //      branch 3.
  //   3. normal: the virtualized window.
  const container = scrollContainerRef.current;
  const viewportPx = container ? container.offsetHeight || container.clientHeight : 0;
  const virtualized = container !== null && viewportPx > 0;

  const rowDiv = (
    key: string | number,
    item: T,
    index: number,
    posStyle: React.CSSProperties,
    measured: boolean,
  ) => (
    <div
      key={key}
      {...(measured ? { ref: measureRef, "data-index": index } : {})}
      {...(rowAttrs?.(item, index) ?? {})}
      className={rowClassName?.(item, index)}
      style={posStyle}
    >
      {renderItem(item, index)}
    </div>
  );

  return (
    // The sizer: `containerRef` (directDomUpdates) lets the virtualizer write
    // its height itself, so a React-owned value must not fight it — the `auto`
    // below only exists to CLEAR a height the library left behind while the
    // viewport measures zero (hidden pane), where there is no library write
    // to correct it.
    <div
      ref={virtualized ? virtualizer.containerRef : undefined}
      {...{ [VIRTUAL_SIZER_ATTR]: "" }}
      style={{
        height: virtualized ? undefined : "auto",
        width: "100%",
        position: "relative",
      }}
    >
      {virtualized
        ? virtualizer.getVirtualItems().map((virtualRow) => {
            const item = items[virtualRow.index];
            if (item === undefined) return null;
            return rowDiv(
              virtualRow.key as string | number,
              item,
              virtualRow.index,
              {
                position: "absolute",
                top: 0,
                left: 0,
                width: "100%",
                // No `transform` here: the virtualizer writes the main-axis
                // position itself (see `directDomUpdates`), and a React-owned
                // transform would overwrite it on the next render.
                ...(rowStyle?.(item, virtualRow.index) ?? {}),
              },
              true,
            );
          })
        : null}
    </div>
  );
}
