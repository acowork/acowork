import React, { useEffect, useLayoutEffect, useRef, useState, useCallback } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { transcriptScrollPolicy } from "./transcriptScrollPolicy";
import { firstVisibleIndexAt, lastVisibleIndexAt, spansOf, visibleSpanOverlaps, type ScrollAnchor } from "./visibleBlockRange";
import { clampedScrollToFn } from "../common/VirtualRowList";
import type { ChatMessage, ExploreStubMeta, ToolApprovalNeededEvent } from "../../lib/types";
import { AgentAvatar } from "../common/AgentAvatar";
import { ExploreBlock } from "./ExploreBlock";
import { MessageBubble } from "./MessageBubble";
import { UserWithAttachmentsBubble } from "./UserWithAttachmentsBubble";
import { ChatDeliverablesRow } from "./ChatDeliverablesRow";
import { ChatPendingJobsRow } from "./ChatPendingJobsRow";
import { isDeliverablesRow, isRevocationsRow } from "../../lib/deliverableFiles";
import type { BackgroundShellJob } from "../../stores/chatStore";
import type { MessageBlock } from "./messageFolder";
import { shouldShowAgentAvatar, shouldShowTrailingAgentHeader } from "./avatarAnchor";
import type { ChatListAdapterV2 } from "./chatListAdapter";
import type { ExploreDetailState } from "../../stores/chatStore";
import { estimateBlockHeight, recordMeasuredHeight } from "./blockHeightEstimator";
import { rowDrawsNothing } from "./messageParts";
import { zeroSizedItems } from "./virtualItemSizes";
import { StreamingSourceBlock } from "./StreamingSourceBlock";
import { EmptyState } from "./EmptyState";
import type { SpeakerKind } from "./speakerBubble";
import { log } from "../../lib/logger";
// ADR-050 post-C5 fix: StreamingSourceBlock is used by VML to render
// isLive assistant blocks (streaming preview).  Thought streaming
// previews are still rendered inside ExploreBlock via ThinkBlock.

// ResizeObserver instances per element.  WeakMap so they're GC'd when the
// element is removed from the DOM (virtual list recycling).
const resizeObservers = new WeakMap<HTMLElement, ResizeObserver>();

// Identity-preserving `items.slice(1)` (AGENTS.md store rule): a fresh array
// per render breaks React.memo on every user row. Keyed by the items array,
// which the adapter keeps stable while the block's content is unchanged.
const partsCache = new WeakMap<ChatMessage[], { len: number; parts: ChatMessage[] }>();
function partsOf(items: ChatMessage[]): ChatMessage[] {
  const hit = partsCache.get(items);
  if (hit && hit.len === items.length) return hit.parts;
  const parts = items.slice(1);
  partsCache.set(items, { len: items.length, parts });
  return parts;
}

// ── Types ────────────────────────────────────────────────────────────

interface VirtualMessageListProps {
  /**
   * ADR-050 C5: The v2 ChatListAdapter — single bridge between
   * chatStore + chatAdapterStore and VML.  Provides blocks (with
   * isLive marking), pagination state/actions, and event subscription.
   */
  adapter: ChatListAdapterV2;
  /**
   * ADR-081 §4.2: block index to highlight (conversation-hit locate).
   * The row gets a transient background tint; null = no highlight.
   */
  highlightBlockIndex?: number | null;
  /**
   * Pre-folded display blocks from the adapter (adapter.blocks).
   * Kept as a separate prop for direct access in the virtualizer's
   * estimateSize and render functions.
   */
  messageBlocks: readonly MessageBlock[];
  /** Whether the session is currently streaming (sessionStatus-derived).
   *  Used by ExploreBlock to mark the last group as streaming. */
  sending: boolean;
  pendingApproval: Record<string, ToolApprovalNeededEvent>;
  currentSessionId: string | null;
  /** ADR-045: Per-tool progress heartbeat, keyed by tool_call_id. */
  toolProgress?: Record<string, { elapsedMs: number; timeoutMs: number }>;
  /** Live thinking state — propagated to the last explore group so it
   *  can render a real-time ThinkBlock. */
  isThinking: boolean;
  thinkingContent: string;
  thinkingStartTime: number | null;
  /** ADR-045: Cancel a single in-flight tool execution. */
  onCancelTool?: (toolCallId: string) => void;
  /** Current agent ID (for AgentAvatar). */
  selectedAgentId: string | null;
  /** The agent's name — the one name the human and the agent both see. */
  agentName: string | undefined;
  /** Agent metadata (for AgentAvatar). */
  selectedAgent: {
    avatar?: string | null;
    version?: string;
    builtin_avatar?: string | null;
    role?: string;
  } | undefined;
  /** User display name (for MessageBubble). */
  userDisplayName: string;
  /** User avatar URL (for MessageBubble). */
  userAvatarUrl: string | null | undefined;
  /** User builtin avatar ID (for MessageBubble). */
  userBuiltinAvatarId: string | null | undefined;
  /**
   * t-01412679: lazy explore-run detail, keyed by stub id — straight from
   * chatStore's `exploreDetails`. `rows` present → the block renders them like
   * a raw run; `error` → it offers a retry.
   */
  exploreDetails?: Record<string, ExploreDetailState>;
  /** Request one stub's detail rows (chatStore.fetchExploreDetail, bound per session). */
  onFetchExploreDetail?: (stubId: string, stub: ExploreStubMeta) => void;
  /**
   * Whether the session's initiator — the speaker on this side — is an Agent
   * rather than a person. Drives the bubble's skin and whether its body is
   * parsed as markdown (`speakerBubble.ts`); an agent-to-agent run's task
   * brief is markdown and must not paint its own syntax as characters.
   */
  userSpeakerKind: SpeakerKind;
  /** The initiator's agent instance id when `userSpeakerKind` is `"agent"`,
   *  else `null`. Needed by `AgentAvatar` as its seed / cache key. */
  userAgentId: string | null;
  /** The initiator agent's package version, for `AgentAvatar`'s cache bust. */
  userAgentVersion: string | null;
  /** Tool approval callback. */
  onApprove: (action: "allow" | "deny", approval: ToolApprovalNeededEvent) => void;
  /** Translation function. */
  t: (key: string, params?: Record<string, unknown>) => string;
  /** Ref to the scroll container (owned by ChatPanel). */
  scrollContainerRef: React.RefObject<HTMLDivElement | null>;
  /** Whether the session is loading. */
  isLoadingSession: boolean;
  /** Session load error message. */
  loadError: string | null;
  /** Raw messages array (for empty-state check). */
  messages: ChatMessage[];
  /** Called when user clicks retry after session load failure. */
  onRetryLoadSession?: () => void;
  /**
   * ADR-126: still-running background shell jobs for this session.
   * Rendered above the latest turn's Deliverables row (Pending Jobs strip).
   */
  backgroundShellJobs?: BackgroundShellJob[];
}

// ── Imperative handle ─────────────────────────────────────────────────────
//
// Exposes pure data-derived queries about the current virtualized layout to
// the parent. Every method returns information that is **strictly derivable
// from the rendered MessageBlock array and the virtualizer's measured
// layout** — no scrollTop pixel guessing, no estimateSize-based heuristics.
//
// Used by ScrollController (in ChatPanel) to:
//   - scroll to top/bottom via scrollToTop/scrollToBottom (used for
//     init scroll, sticky-bottom, and jump target).

export interface VirtualMessageListHandle {
  /**
   * Index (into the messageBlocks array) of the first block currently
   * visible in the viewport, or null if the virtualizer has no measured
   * layout yet (e.g. immediately after mount).
   */
  getFirstVisibleBlockIndex: () => number | null;
  /**
   * The window-relative index range the viewport actually shows — the visible
   * ends, not the rendered ones (the rendered window is padded by `overscan`;
   * see ./visibleBlockRange.ts). The turn rail and the reading-position
   * snapshot both read this instead of `getVirtualItems()`.
   */
  getVisibleBlockRange: () => { first: number; last: number } | null;
  /**
   * How much of each rendered row the viewport actually shows, in pixels — the
   * input the turn rail needs to name the exchange being READ rather than the
   * one whose last line is clipped at the top edge (see ./turnIndex.ts
   * `dominantTurnIndex`).
   */
  getVisibleBlockOverlaps: () => { index: number; overlap: number }[] | null;
  /**
   * Content-derived blockId of the first visible block, or null.
   * Stable across session switches; used for data-driven scroll restoration.
   */
  getFirstVisibleBlockId: () => string | null;
  /**
   * The reading position as data: which block the reader is looking at AND how
   * far into it the viewport sits. `blockId` alone cannot express a position —
   * a block may be an entire explore run, so aligning its top scrolls the reader
   * back to the head of the run (see ./visibleBlockRange.ts).
   */
  getScrollAnchor: () => ScrollAnchor | null;
  /**
   * Index of the last block currently visible in the viewport, or null.
   */
  getLastVisibleBlockIndex: () => number | null;
  /**
   * ADR-050 C5: returns true when the trailing live (isLive) block is
   * within the current viewport.  Used by the scroll controller to gate
   * streaming-block refreshes — when the live block is off-screen the
   * controller skips DOM churn entirely.
   */
  isStreamingBlockInViewport: () => boolean;
  /**
   * Scroll to the last virtual item, using virtualizer.scrollToIndex
   * (data-driven).  Returns false when nothing moved (zero virtual items, or
   * the virtualizer has not attached a scroll element yet) so the caller can
   * tell "positioned" from "no-op" instead of assuming success.
   */
  scrollToBottom: () => boolean;
  /**
   * Scroll to the first virtual item, using virtualizer.scrollToIndex
   * with align: "start".  No-op if there are zero virtual items.
   */
  scrollToTop: () => void;
  /**
   * Scroll to a specific block index.  Used by the scroll controller
   * to fulfill `adapter.scrollToPosition()` requests.
   */
  scrollToIndex: (index: number) => void;
  /**
   * Scroll to the block with the given content-derived blockId.
   * Data-driven replacement for pixel-based restoration.
   * Returns true only when the block was found AND the virtualizer has a
   * scroll element to move (see `scrollToBottom` for the same precondition);
   * false means nothing moved, so the caller must not treat the viewport as
   * positioned.
   */
  scrollToBlockId: (blockId: string, offsetWithinBlock?: number) => boolean;
}

// ── Component ───────────────────────────────────────────────────────

/**
 * Virtualized message list.
 *
 * IMPORTANT: This component MUST receive a `key` prop tied to the current
 * session (e.g. `key={currentScrollKey}`) from its parent.  The `key`
 * forces React to unmount and remount the entire component on session
 * switch, which creates a fresh `Virtualizer` instance with
 * `scrollOffset = 0`.  Without this, the Virtualizer instance persists
 * across sessions and its internal `scrollOffset` retains the previous
 * session's scroll position, causing `getVirtualItems()` to return an
 * empty array when the old offset exceeds the new session's total size.
 */
export const VirtualMessageList = React.forwardRef<
  VirtualMessageListHandle,
  VirtualMessageListProps
>(function VirtualMessageList(props, ref) {
  const {
    adapter,
    messageBlocks,
    sending,
    pendingApproval,
    currentSessionId,
    toolProgress,
    onCancelTool,
    isThinking,
    thinkingContent,
    thinkingStartTime,
    selectedAgentId,
    agentName,
    selectedAgent,
    userDisplayName,
    userAvatarUrl,
    userBuiltinAvatarId,
    exploreDetails,
    onFetchExploreDetail,
    userSpeakerKind,
    userAgentId,
    userAgentVersion,
    onApprove,
    t,
    scrollContainerRef,
    isLoadingSession,
    loadError,
    messages,
    onRetryLoadSession,
    highlightBlockIndex,
    backgroundShellJobs,
  } = props;
  const pendingJobs = backgroundShellJobs ?? [];

  // ── Refs ────────────────────────────────────────────────────────

  // ── Container width (self-measured) ─────────────────────────────
  //
  // VirtualMessageList owns its own width measurement via
  // scrollContainerRef.  The scroll container div exists unconditionally
  // in ChatPanel's JSX, so its ref is available in useLayoutEffect.
  //
  // React guarantees that setState inside useLayoutEffect is flushed
  // synchronously before the browser paints.  This means the
  // ScrollController's init-scroll effect (in ChatPanel) will skip on
  // the first invocation (containerWidth is still 0), then fire on the
  // synchronous re-render (containerWidth > 0), all before the first
  // paint.  No flushSync, no rAF, no force-overscan.
  const [containerWidth, setContainerWidth] = useState(0);
  // Scroll element identity, captured once the parent's ref populates (it lands
  // after this child's effects). Identity-stable: same node -> no re-render.
  // Keying the ResizeObserver on it builds the observer ONCE per element instead
  // of tearing it down and rebuilding on every commit.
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

  // Subsequent width changes (window resize, pane split). ONE source —
  // clientWidth, the same value the layout effect reads — so the two paths can
  // never disagree. (contentRect.width excludes padding and is fractional;
  // mixing it with clientWidth ping-ponged the width every frame.)
  useEffect(() => {
    if (!scrollEl) return;
    const ro = new ResizeObserver(() => {
      const w = scrollEl.clientWidth;
      setContainerWidth((prev) => (prev === w ? prev : w));
    });
    ro.observe(scrollEl);
    return () => ro.disconnect();
  }, [scrollEl]);

  // ── Virtualizer ──────────────────────────────────────────────────
    // Created fresh on every mount (thanks to parent's key={currentScrollKey}).
    // initialOffset: 0 — scroll restoration is data-driven (blockId) and is
    // performed by the scroll controller after blocks arrive, so the
    // virtualizer starts from the top and is then positioned imperatively.
    //
    // estimateSize delegates to the data-driven estimator in
    // `blockHeightEstimator.ts`.  ResizeObserver + module-level measurement
    // cache (blockHeightEstimator.ts) feed real DOM heights back into the
    // estimator, so after each block is in view once its height in the
    // virtualizer's measurementsCache is exact.
  const messageBlocksRef = useRef(messageBlocks);
  messageBlocksRef.current = messageBlocks;
  const containerWidthRef = useRef(containerWidth);
  containerWidthRef.current = containerWidth;
  // `estimateSize` is created once (empty deps), so it reads `sending` through
  // a ref — same reason the two above are refs.
  const sendingRef = useRef(sending);
  sendingRef.current = sending;

  const estimateSize = React.useCallback(
    (index: number) => {
      // A row that draws NOTHING must estimate as nothing — see
      // `rowDrawsNothing`. Its estimate would otherwise stay in the
      // virtualizer's total (the scroll content) forever, because a null row is
      // 0px tall and a 0px element is never measured back to the truth.
      const blocks = messageBlocksRef.current;
      if (
        rowDrawsNothing(
          blocks[index]?.items?.[0],
          index === blocks.length - 1,
          sendingRef.current,
        )
      ) {
        return 0;
      }
      return estimateBlockHeight(index, blocks, containerWidthRef.current);
    },
    [], // eslint-disable-line react-hooks/exhaustive-deps
  );

  const virtualizer = useVirtualizer({
    count: messageBlocks.length,
    getScrollElement: () => scrollContainerRef.current,
    estimateSize,
    overscan: 5,
    gap: 4,
    initialOffset: 0,
    // getItemKey: use content-derived blockId so the virtualizer's internal
    // measurement cache survives prepend/append. Without this, the cache is
    // keyed by index and all measurements shift when items are prepended,
    // making getTotalSize() inaccurate and breaking the scrollHeight delta.
    getItemKey: (index: number) => messageBlocksRef.current[index]?.blockId ?? index,
    // The chat scroll contract (which edge is stable, when we follow) lives in
    // ./transcriptScrollPolicy.ts so it can be asserted without rendering a
    // virtualized transcript.  Following is EXECUTING-only: `sending` is the
    // canonical `isProcessing(sessionStatus)` signal, never a second notion of
    // busy — an idle session must not be pulled to the tail by a page load, a
    // fold rebuild or a late measurement.
    ...transcriptScrollPolicy(sending),
    // measureElement: read the element, never the cache.
    //
    // virtual-core's DEFAULT measurement (3.17.1, `index.js` measureElement)
    // answers an imperative call with `itemSizeCache.get(key)` whenever a
    // cached size exists, and only falls back to `element.offsetHeight`
    // when there is none.  That makes a WRONG cached size permanent: the
    // cache is consulted instead of the DOM, so `measureElement(el)` hands
    // `resizeItem` the same stale number it already holds, `delta === 0`,
    // and nothing is written.  A single 0 measured at mount (the pane is
    // laid out after the ref fires, or the session is being switched) froze
    // that row at 0px forever: everything below it moved up by the row's
    // real height and the deliverables row landed ON TOP of the answer
    // bubble.  Re-mounting could not repair it either — the mount-path
    // measurement read the poisoned cache back.
    //
    // Reading the DOM here makes every measurement self-correcting: the
    // number passed to `resizeItem` is always the element's own height, so
    // the cache can only ever be overwritten with the truth.
    measureElement: (el: HTMLElement) => el.offsetHeight,
    // Shared clamped scrollToFn. The forced +1/back toggle MUST only fire
    // when the virtualizer's offset is actually stale: at steady state it
    // manufactured two scroll events per call, each committing a re-render
    // whose follow logic called scrollToFn again — a feedback loop that
    // never converges (the 23.6s sync commit storm on tab open). Layout
    // changes once; after one correcting re-render nothing may re-fire.
    scrollToFn: clampedScrollToFn,
  });

  // ── measureElement + ResizeObserver ──────────────────────────────
  // virtualizer.measureElement fires on mount, but async content (Mermaid
  // 200ms debounce, code highlighting) changes height AFTER mount.  The
  // initial measurement is wrong; we need to re-measure when the element
  // actually settles.
  //
  // Each item gets a ResizeObserver.  On any size change, debounce 300ms
  // then re-call measureElement.  This gradually corrects totalSize toward
  // the true value - the scrollbar "converges" rather than "jumps".
  //
  // Observers are tracked in a WeakMap so they're GC'd when the element is
  // removed from the DOM (virtual list recycling).
  const measureElementRef = useRef<((el: HTMLElement | null) => void) | null>(null);
  measureElementRef.current = virtualizer.measureElement;

  /**
   * Wrapped version of virtualizer.measureElement that catches
   * NotAllowedError from @tanstack/virtual-core's internal ResizeObserver.
   *
   * The virtual-core library calls `ResizeObserver.observe(target, { box: 'border-box' })`
   * inside its ResizeObserver callback.  In WKWebView (Tauri), when the virtual
   * list recycles a DOM element that is still being observed, the observe() call
   * can throw a NotAllowedError.  This is harmless — the element is about to be
   * recycled anyway — but the error propagates through the ResizeObserver, which
   * logs it as "ERR – NotAllowedError" via console.error.  We swallow it here.
   *
   * See: @tanstack/virtual-core/dist/esm/index.js:238 (.observe(target, { box: "border-box" }))
   */
  const safeMeasureElement = useCallback((el: HTMLElement | null) => {
    const fn = measureElementRef.current;
    if (!fn) return;
    try {
      fn(el);
    } catch (e) {
      if (e instanceof DOMException && e.name === "NotAllowedError") {
        // Swallow — element is being recycled, the measurement is moot.
        return;
      }
      // Re-throw unexpected errors so they're not silently hidden.
      throw e;
    }
  }, []);

  /**
   * Measure an element only when it currently has a height.
   *
   * A row that mounts inside a pane which is not laid out yet (session
   * switch, `display:none` tab, first frame after a tab open) reports
   * `offsetHeight === 0`.  Reporting that to the virtualizer is worse than
   * reporting nothing: `resizeItem(index, 0)` writes 0 into `itemSizeCache`,
   * where it outlives the layout because the element's own size never
   * *changes* afterwards — the ResizeObserver has no transition to report,
   * so the row stays 0px tall and every row below moves up on top of it.
   * Nothing to report is safe: the observer below fires as soon as the
   * element does get a height.
   */
  const measureIfSized = useCallback((el: HTMLElement | null) => {
    if (!el || el.offsetHeight <= 0) return;
    safeMeasureElement(el);
  }, [safeMeasureElement]);

  const measureRef = useCallback((el: HTMLElement | null) => {
    // measureElement on mount: writes whatever height the item has at the
    // moment of mount into the virtualizer cache.  ResizeObserver below
    // then fires whenever the size changes (e.g. Mermaid SVG finishes
    // rendering) and re-calls measureElement.
    //
    // We also write the observed height into a module-level cache keyed
    // by MessageBlock.blockId (see blockHeightEstimator.ts).  estimateSize
    // consults that cache on the next render, so once an item has been
    // measured its real height is preserved across re-mounts (virtual
    // list recycling) and across re-opens of the same session — fixing
    // the "scroll back to top, scroll bar shrinks, can't reach bottom"
    // cycle that happens when measurement-driven cache writes are lost.
    // A zero-height element is NOT measured: the ref fires before the row
    // has content (and while a session pane is being switched), and writing
    // that 0 into the virtualizer is what froze rows at 0px.  The
    // ResizeObserver reports the real height the moment there is one.
    measureIfSized(el);
    if (!el) return;
    const idxAttr = el.dataset.index;
    if (idxAttr !== undefined) {
      const idx = parseInt(idxAttr, 10);
      const block = messageBlocksRef.current[idx];
      if (block && el.offsetHeight > 0) {
        recordMeasuredHeight(block.blockId, el.offsetHeight);
      }
    }
    if (resizeObservers.has(el)) return;
    const ro = new ResizeObserver(() => {
      measureIfSized(el);
      // Re-record on every async-render-driven size change.  recordMeasuredHeight
      // no-ops on <2px drift and overwrites on larger drift (e.g. Mermaid SVG
      // finishing its render, growing from ~140px → ~500px).
      const idxAttr2 = el.dataset.index;
      if (idxAttr2 !== undefined) {
        const idx2 = parseInt(idxAttr2, 10);
        const block2 = messageBlocksRef.current[idx2];
        if (block2 && el.offsetHeight > 0) {
          recordMeasuredHeight(block2.blockId, el.offsetHeight);
        }
      }
    });
    ro.observe(el);
    resizeObservers.set(el, ro);
  }, []);

  // ── Zero-height repair (the poisoned-cache exit) ──────────────────
  // Runs on every commit but costs nothing in the normal case: it scans the
  // already-computed virtual items and only touches the DOM when the
  // virtualizer still holds a 0 for a row it is rendering.  See
  // ./virtualItemSizes.ts for why a 0 cannot repair itself.
  //
  // The row is found through `[data-index]` on purpose: `elementsCache` is
  // keyed by the measurements that ALREADY happened, so the one row whose
  // measurement is missing (the broken one) is exactly the row it does not
  // list.  A row this returns is a row the virtualizer says it is drawing,
  // so a miss here only means "not mounted yet" and is skipped.
  useLayoutEffect(() => {
    const zero = zeroSizedItems(virtualizer.getVirtualItems());
    if (zero.length === 0) return;
    const scroller = scrollContainerRef.current;
    if (!scroller) return;
    for (const item of zero) {
      const el = scroller.querySelector<HTMLElement>(`[data-index="${item.index}"]`);
      if (!el || el.offsetHeight <= 0) continue;
      virtualizer.resizeItem(item.index, el.offsetHeight);
    }
  });

  // ── No hand-written bottom pin ────────────────────────────────────
  // This component used to re-write `scrollTop = scrollHeight - clientHeight`
  // from a commit-time layout effect while "armed" (bottomAnchor.ts).  That
  // writer raced the virtualizer: the virtualizer computes its visible window
  // from the offset it holds, and the pin corrected the DOM offset one commit
  // later — so every content batch committed one frame whose window was
  // computed at the PREVIOUS offset, that window did not contain the tail, the
  // tail unmounted, and the next frame mounted it again at the new offset.
  // Measured: five unmount/mount cycles of the deliverables row per restore.
  //
  // The physics now belong to `@tanstack/virtual-core` 3.17: `anchorTo: "end"`
  // resolves the anchor INSIDE `setOptions`, on the commit the data changed in
  // (virtual-core 3.16.1), and `followOnAppend` follows appends only while the
  // session is executing and the viewport was already at the end.  Nothing
  // here may write `scrollTop` again.

  // ── Wheel probe (temporary) ───────────────────────────────────────
  // Question this answers, and nothing else: "切到正在跑的会话后，轮子往上滚却
  // 被顶回底部，只有点'上箭头'才自由" — is a user scroll-up being UNDONE?
  //
  // The first version of this probe checked `scrollTop` one frame after the
  // wheel, which is too early (the compositor applies wheel scroll later), so it
  // reported "no scroll" on healthy scrolling. This one samples three times and
  // only speaks when the offset came BACK to where it was — the yank.
  //
  // The mechanism under test: `followOnAppend` is `transcriptScrollPolicy(
  // sending)`, so while the session executes the virtualizer re-anchors to the
  // tail on every commit whose (lagging) `scrollOffset` still reads "at the
  // end". At 60-80 commits/s one lands inside the wheel's own frame, so a
  // 100 px wheel-up is reverted before it is ever 8 px clear of the end
  // (`scrollEndThreshold`) — while `jumpToTop` moves thousands of pixels at
  // once, which is why only the arrow escapes.
  //
  // ponytail: diagnostic — one line per second at most, only for an undone
  // wheel-up. Delete once the report is explained.
  useEffect(() => {
    const el = scrollContainerRef.current;
    if (!el) return;
    let lastAt = 0;
    const onWheel = (e: WheelEvent) => {
      if (e.deltaY >= 0) return; // only a scroll-UP is the reported symptom
      const before = el.scrollTop;
      const maxBefore = el.scrollHeight - el.clientHeight;
      if (maxBefore - before < 200) return; // nothing above: the edge, not a yank
      if (performance.now() - lastAt < 1000) return;
      const samples: number[] = [];
      const sample = () => samples.push(el.scrollTop);
      requestAnimationFrame(sample);
      setTimeout(sample, 150);
      setTimeout(() => {
        sample();
        const top = el.scrollTop;
        // Moved up and stayed: healthy.
        if (top < before - 8) return;
        lastAt = performance.now();
        log.warn(
          `[vml-yank] dy=${Math.round(e.deltaY)} before=${before} after=${top} ` +
            `maxBefore=${maxBefore} maxAfter=${el.scrollHeight - el.clientHeight} ` +
            `samples=${samples.map((s) => Math.round(s)).join("/")} ` +
            `offset=${virtualizer.scrollOffset} total=${Math.round(virtualizer.getTotalSize())} ` +
            `count=${messageBlocks.length} first=${virtualizer.getVirtualItems()[0]?.index ?? -1} ` +
            `sending=${sendingRef.current}`,
        );
      }, 300);
    };
    el.addEventListener("wheel", onWheel, { passive: true });
    return () => el.removeEventListener("wheel", onWheel);
  }, [virtualizer, messageBlocks.length]);

  // ── Imperative handle ─────────────────────────────────────
  // Exposes data-derived queries and scroll actions to the parent
  // (ScrollController). None of the queries rely on scrollTop pixel math
  // or estimateSize-based heuristics; everything comes from
  // virtualizer.getVirtualItems() intersecting the messageBlocks array.
  React.useImperativeHandle(
    ref,
    () => ({
      getFirstVisibleBlockIndex: () => {
        const el = scrollContainerRef.current;
        const items = virtualizer.getVirtualItems();
        if (items.length === 0) return null;
        // `items[0]` is the first RENDERED row, and the rendered window is
        // padded by `overscan` on both sides — so it sits `overscan` blocks
        // ABOVE the first visible one. Saving that as a reading position and
        // restoring it scrolls the reader that many blocks up the history.
        // Visibility is decided against the DOM's own scroll offset.
        const offset = el ? el.scrollTop : virtualizer.scrollOffset ?? 0;
        return firstVisibleIndexAt(spansOf(items), offset);
      },
      getFirstVisibleBlockId: () => {
        const el = scrollContainerRef.current;
        const items = virtualizer.getVirtualItems();
        if (items.length === 0) return null;
        const offset = el ? el.scrollTop : virtualizer.scrollOffset ?? 0;
        const index = firstVisibleIndexAt(spansOf(items), offset);
        return index === null ? null : messageBlocksRef.current[index]?.blockId ?? null;
      },
      getScrollAnchor: () => {
        // The reading position, expressed so that a restore can land on it: the
        // block AND how far into it the viewport sits. A block is not a fixed
        // size — one explore run can hold hundreds of messages and thousands of
        // pixels — so `blockId` alone only says "somewhere in this run", and
        // aligning the run's top is exactly how a restore jumps to the head of
        // the history. Both numbers come from the same measured spans.
        const el = scrollContainerRef.current;
        const items = virtualizer.getVirtualItems();
        if (items.length === 0) return null;
        const spans = spansOf(items);
        const offset = el ? el.scrollTop : virtualizer.scrollOffset ?? 0;
        const index = firstVisibleIndexAt(spans, offset);
        if (index === null) return null;
        const blockId = messageBlocksRef.current[index]?.blockId ?? null;
        const span = spans.find((s) => s.index === index);
        if (blockId === null || span === undefined) return null;
        return {
          blockId,
          index,
          offsetWithinBlock: Math.max(0, Math.round(offset - span.start)),
          blockHeight: Math.max(1, Math.round(span.end - span.start)),
        };
      },
      getVisibleBlockRange: () => {
        const el = scrollContainerRef.current;
        const items = virtualizer.getVirtualItems();
        if (items.length === 0) return null;
        const spans = spansOf(items);
        const offset = el ? el.scrollTop : virtualizer.scrollOffset ?? 0;
        const viewport = el ? el.clientHeight : 0;
        const first = firstVisibleIndexAt(spans, offset);
        const last = lastVisibleIndexAt(spans, offset, viewport);
        if (first === null || last === null) return null;
        return { first, last };
      },
      getVisibleBlockOverlaps: () => {
        const el = scrollContainerRef.current;
        const items = virtualizer.getVirtualItems();
        if (items.length === 0) return null;
        const offset = el ? el.scrollTop : virtualizer.scrollOffset ?? 0;
        const viewport = el ? el.clientHeight : 0;
        return visibleSpanOverlaps(spansOf(items), offset, viewport);
      },
      getLastVisibleBlockIndex: () => {
        const el = scrollContainerRef.current;
        const items = virtualizer.getVirtualItems();
        if (items.length === 0) return null;
        const offset = el ? el.scrollTop : virtualizer.scrollOffset ?? 0;
        const viewport = el ? el.clientHeight : 0;
        return lastVisibleIndexAt(spansOf(items), offset, viewport);
      },
      isStreamingBlockInViewport: () => {
        // Find the trailing live block index (last block with isLive).
        const blocks = messageBlocksRef.current;
        let liveIdx = -1;
        for (let i = blocks.length - 1; i >= 0; i--) {
          if (blocks[i].isLive) { liveIdx = i; break; }
        }
        if (liveIdx < 0) return false;
        const el = scrollContainerRef.current;
        const items = virtualizer.getVirtualItems();
        if (items.length === 0) return false;
        const spans = spansOf(items);
        const offset = el ? el.scrollTop : virtualizer.scrollOffset ?? 0;
        const viewport = el ? el.clientHeight : 0;
        const first = firstVisibleIndexAt(spans, offset);
        const last = lastVisibleIndexAt(spans, offset, viewport);
        if (first === null || last === null) return false;
        return liveIdx >= first && liveIdx <= last;
      },
      scrollToBottom: () => {
        const count = virtualizer.options.count;
        if (count === 0) return false;
        // Same precondition as scrollToBlockId: `scrollToEnd` is a silent
        // no-op while no scroll element is attached, so reporting success
        // there would tell the caller the viewport is positioned while it is
        // still at initialOffset.
        if (!virtualizer.scrollElement) return false;
        // `scrollToEnd` mounts the tail items, measures them and keeps the
        // offset pinned to the growth (end anchoring) — the convergence the
        // deleted pin used to ride on every commit, without a second writer.
        virtualizer.scrollToEnd({ behavior: "auto" });
        return true;
      },
      scrollToTop: () => {
        const count = virtualizer.options.count;
        if (count === 0) return;
        // No scroll-element guard here: this method reports nothing.  Every
        // caller that needs to know whether the viewport actually moved goes
        // through scrollToBottom / scrollToBlockId, which do return a boolean.
        virtualizer.scrollToIndex(0, { align: "start" });
      },
      scrollToIndex: (index: number) => {
        const count = virtualizer.options.count;
        if (count === 0) return;
        const clamped = Math.max(0, Math.min(index, count - 1));
        virtualizer.scrollToIndex(clamped, { align: "start" });
      },
      scrollToBlockId: (blockId: string, offsetWithinBlock = 0) => {
        const blocks = messageBlocksRef.current;
        const idx = blocks.findIndex((b) => b.blockId === blockId);
        if (idx < 0) return false;
        // Same precondition as scrollToBottom: virtualizer.scrollToIndex is a
        // SILENT no-op while the virtualizer has not attached its scroll
        // element, so returning true there would tell the caller the viewport
        // is positioned when it is still sitting at initialOffset: 0.  The
        // blockId restore path is the common one (user was browsing), so a
        // false positive here re-introduces the top-latch this contract
        // exists to prevent.
        if (!virtualizer.scrollElement) return false;
        virtualizer.scrollToIndex(idx, { align: "start" });
        // Re-add the reader's offset INSIDE the block (see getScrollAnchor).
        // `scrollToOffset` keeps the virtualizer's own bookkeeping in step;
        // writing `scrollTop` here would leave it stale.
        const el = scrollContainerRef.current;
        if (offsetWithinBlock > 0 && el) {
          virtualizer.scrollToOffset(Math.max(0, el.scrollTop + offsetWithinBlock));
        }
        return true;
      },
    }),
    [virtualizer, messageBlocks],
  );

  // ── Scroll effects ──
  // All scroll-related effects (init scroll, scrollHeight delta, sticky-bottom,
  // ensure-renderable, jump target) have been moved to useScrollController.ts.
  // VML now only owns: width measurement, virtualizer creation, rendering,
  // and the imperative handle (scrollToBottom/scrollToTop/getFirstVisible/...).

  // ── Render ───────────────────────────────────────────────────────
  return (
    <>
      {/* Loading more indicator at top */}
      {adapter.isLoading && (
        <div className="flex items-center justify-center py-2">
          <span className="inline-block h-4 w-4 animate-spin rounded-full border-2 border-border-strong border-t-zinc-600 dark:border-t-zinc-300" />
          <span className="ml-1.5 text-10 text-text-tertiary ">Loading more...</span>
        </div>
      )}

      {/* Loading session indicator */}
      {isLoadingSession && messages.length === 0 && (
        <div className="absolute inset-0 flex items-center justify-center">
          <div className="text-center">
            <span className="inline-block h-8 w-8 animate-spin rounded-full border-2 border-border-strong border-t-zinc-600 dark:border-t-zinc-300" />
            <p className="mt-3 text-xs text-text-tertiary ">Loading conversation...</p>
          </div>
        </div>
      )}

      {loadError && !isLoadingSession && (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-3 px-4">
          <div className="max-w-md rounded-md border border-danger-border bg-danger-surface p-3 text-xs text-danger-text">
            {t("chatPanel.sessionLoadFailed")}
            {loadError && <div className="mt-1 text-danger-icon">{loadError}</div>}
          </div>
          <button
            onClick={() => onRetryLoadSession?.()}
            className="rounded-md bg-surface-hover px-3 py-1.5 text-xs text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
          >
            {t("chatPanel.retry")}
          </button>
        </div>
      )}

      {!loadError && !isLoadingSession && messages.length === 0 && (
        <EmptyState />
      )}

      {/* Virtualized message list */}
      {messageBlocks.length > 0 && (
        <div
          style={{
            height: virtualizer.getTotalSize(),
            width: "100%",
            position: "relative",
          }}
        >
          {virtualizer.getVirtualItems().map((virtualRow) => {
            // ADR-050 C5: trailing extra-item slots (replying / compacting
            // indicators) removed.  The virtualizer count === messageBlocks.length;
            // every virtualRow.index maps directly to a MessageBlock.  Live
            // streaming content is rendered inside the trailing isLive block
            // via StreamingSourceBlock (see explore_group / assistant rendering
            // below).
            const item = messageBlocks[virtualRow.index];

            return (
              <div
                key={virtualRow.key}
                ref={measureRef}
                data-index={virtualRow.index}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  transform: `translateY(${virtualRow.start}px)`,
                  // ADR-081 §4.2: locate highlight — transient tint on the
                  // target block (ChatPanel clears pendingLocate after 5s).
                  ...(highlightBlockIndex === virtualRow.index
                    ? {
                        backgroundColor: "var(--color-highlight-locate)",
                        borderRadius: 8,
                        transition: "background-color 0.6s ease",
                      }
                    : {}),
                }}
              >
                {/* Agent header — shown before first agent message after a user block.
                    Anchoring logic lives in ./avatarAnchor.ts. */}
                {shouldShowAgentAvatar(messageBlocks, virtualRow.index) && (
                  <div className="flex items-center gap-2 mb-2 mt-1">
                    <AgentAvatar
                      agentId={selectedAgentId ?? ""}
                      displayName={agentName}
                      avatarUrl={selectedAgent?.avatar}
                      version={selectedAgent?.version}
                      builtinAvatarId={selectedAgent?.builtin_avatar ?? null}
                      size={40}
                      className="shrink-0"
                    />
                    <div className="flex flex-col">
                      <span className="text-xs font-medium text-text-tertiary ">
                        {agentName}
                      </span>
                      {selectedAgent?.role && (
                        <span className="text-10 leading-tight text-text-tertiary ">
                          {selectedAgent.role}
                        </span>
                      )}
                    </div>
                  </div>
                )}

                {/* Explore group - aggregated think + tool calls/results */}
                {item.type === "explore_group" && (() => {
                  // Liveness comes from the Runtime, not from "what follows in
                  // this window" — a run whose closing reply sits past the page
                  // edge used to read as still exploring (see `MessageBlock.open`).
                  // A lazy stub is a folded run, so it is settled by construction.
                  const settled = item.lazy === true ? true : !item.open;
                  const isLastGroup = virtualRow.index === messageBlocks.length - 1;
                  // ADR-035 convergent model: no placeholder messages with
                  // isStreaming=true exist in messages[] anymore.  The
                  // streaming state is driven solely by `sending` (which
                  // reflects isAssistantReplying / session active status).
                  const isStreamingGroup = sending && isLastGroup;
                  // Live thought attaches ONLY to the active (last) explore
                  // group.  Historical explore groups must never render the
                  // streaming ThinkBlock — otherwise every expanded past
                  // block would show a phantom "正在思考..." entry because
                  // their items[] lack a frozen thought message, satisfying
                  // ExploreBlock's `liveThoughtNotYetLoaded` predicate.
                  // Converging all three live-thought props through this
                  // single flag ensures a future internal change in
                  // ExploreBlock cannot regress this scope again.
                  const liveThoughtAttaches = isThinking && isLastGroup;
                  return (
                    <div className="ml-12">
                      <ExploreBlock
                        items={item.items}
                        isStreaming={isStreamingGroup}
                        pendingApproval={pendingApproval}
                        currentSessionId={currentSessionId}
                        onApprove={onApprove}
                        onCancelTool={onCancelTool}
                        toolProgress={toolProgress}
                        settled={settled}
                        isThinking={liveThoughtAttaches}
                        thinkingContent={liveThoughtAttaches ? thinkingContent : ""}
                        thinkingStartTime={liveThoughtAttaches ? thinkingStartTime : null}
                        isLive={item.isLive}
                        // t-01412679: lazy-stub plumbing — cache lookup by
                        // stub id, fetch bound to (stubId, stub) on the store.
                        stub={item.stub}
                        details={item.stubId ? exploreDetails?.[item.stubId]?.rows : undefined}
                        detailError={item.stubId ? exploreDetails?.[item.stubId]?.error : undefined}
                        onFetchDetail={item.stubId && item.stub ? () => onFetchExploreDetail?.(item.stubId!, item.stub!) : undefined}
                        // A locate hit inside a collapsed lazy block is the
                        // reader asking for that row: open it (its expand then
                        // pulls the detail). Same lifetime as the highlight.
                        autoExpand={highlightBlockIndex === virtualRow.index}
                      />
                    </div>
                  );
                })()}

                {/* Regular message */}
                {item.type !== "explore_group" && item.type !== "user_with_parts" && (() => {
                  const msg = item.items[0];
                  // ADR-119: the turn's deliverables row. A `system` entry that
                  // is nobody's part — it describes what the turn produced, and
                  // it draws its own line of thumbnails instead of a bubble.
                  if (isDeliverablesRow(msg)) {
                    // ADR-119: the banner is the turn's END-OF-TURN settlement,
                    // not a live feed of the turn's writes. Mid-turn it would
                    // list files the turn is still free to delete (the
                    // survivorship sweep that removes them only runs when the
                    // round closes), so it waits for idle. The active turn's
                    // banner is always the last block — the derivation appends
                    // it after the turn's last row — so this hides exactly the
                    // in-progress one and never a finished turn's. The test is
                    // `rowDrawsNothing` — the SAME rule the estimator reads, so
                    // a row that draws nothing also estimates as nothing (the
                    // blank below the last row came from exactly that
                    // disagreement).
                    if (
                      rowDrawsNothing(
                        msg,
                        virtualRow.index === messageBlocks.length - 1,
                        sending,
                      )
                    ) {
                      return null;
                    }
                    // ADR-126: Pending Jobs sits above Deliverables on the
                    // latest turn only (live background shells belong to the
                    // current session tip, not historical turns).
                    const isLatestDeliverables = (() => {
                      for (let i = messageBlocks.length - 1; i >= 0; i--) {
                        const b = messageBlocks[i];
                        if (b?.items?.[0] && isDeliverablesRow(b.items[0])) {
                          return i === virtualRow.index;
                        }
                      }
                      return false;
                    })();
                    return (
                      <>
                        {/* Pending Jobs only when the turn is idle — mid-turn
                            soft-yields that finish before idle would otherwise
                            flash a Pending chip like a bug. */}
                        {isLatestDeliverables &&
                        !sending &&
                        pendingJobs.length > 0 ? (
                          <ChatPendingJobsRow jobs={pendingJobs} />
                        ) : null}
                        <ChatDeliverablesRow
                          message={msg}
                          agentId={selectedAgentId as string | undefined}
                        />
                      </>
                    );
                  }
                  // ADR-119 survivorship: revocation facts are consumed by
                  // deriveDeliverables; if one still reaches the renderer, draw
                  // nothing rather than an empty system bubble.
                  if (isRevocationsRow(msg)) {
                    return null;
                  }
                  // Tip of the transcript with background shells but no
                  // Deliverables banner yet — still show Pending Jobs.
                  const tipPending =
                    !sending &&
                    pendingJobs.length > 0 &&
                    virtualRow.index === messageBlocks.length - 1;
                  // ADR-050 post-C5 fix: isLive assistant block -> streaming preview
                  if (item.isLive && msg.type === "assistant") {
                    return (
                      <>
                        <div className="ml-12">
                          <StreamingSourceBlock
                            content={msg.content}
                            isStreaming={true}
                            startTime={msg.timestamp}
                            variant="assistant"
                          />
                        </div>
                        {tipPending ? <ChatPendingJobsRow jobs={pendingJobs} /> : null}
                      </>
                    );
                  }
                  // Normal message (history or non-streaming)
                  return (
                    <>
                      <MessageBubble
                        message={msg}
                        currentSessionId={currentSessionId ?? ""}
                        liveUserName={userDisplayName}
                        liveUserAvatarUrl={userAvatarUrl}
                        liveUserBuiltinAvatarId={userBuiltinAvatarId}
                        speakerKind={userSpeakerKind}
                        senderAgentId={userAgentId}
                        senderAgentVersion={userAgentVersion}
                      />
                      {tipPending ? <ChatPendingJobsRow jobs={pendingJobs} /> : null}
                    </>
                  );
                })()}

                {/* User turn: the words plus their parts (attachments
                    ADR-046, references ADR-107) */}
                {item.type === "user_with_parts" && (() => {
                  const userMsg = item.items[0];
                  const parts = partsOf(item.items);
                  return (
                    <UserWithAttachmentsBubble
                      userMessage={userMsg}
                      parts={parts}
                      currentSessionId={currentSessionId ?? ""}
                      liveUserName={userDisplayName}
                      liveUserAvatarUrl={userAvatarUrl}
                      liveUserBuiltinAvatarId={userBuiltinAvatarId}
                      speakerKind={userSpeakerKind}
                      senderAgentId={userAgentId}
                      senderAgentVersion={userAgentVersion}
                      agentId={selectedAgentId as string | undefined}
                    />
                  );
                })()}

                {/* Trailing agent header - shown after the last user block,
                    before the agent has replied.  Provides the "agent is
                    about to respond" visual anchor.  When the agent reply
                    arrives, the user block is no longer last and this
                    disappears; the agent block's own header (via
                    shouldShowAgentAvatar) takes over. */}
                {shouldShowTrailingAgentHeader(messageBlocks, virtualRow.index) && (
                  <div className="flex items-center gap-2 mb-2 mt-1">
                    <AgentAvatar
                      agentId={selectedAgentId ?? ""}
                      displayName={agentName}
                      avatarUrl={selectedAgent?.avatar}
                      version={selectedAgent?.version}
                      builtinAvatarId={selectedAgent?.builtin_avatar ?? null}
                      size={40}
                      className="shrink-0"
                    />
                    <div className="flex flex-col">
                      <span className="text-xs font-medium text-text-tertiary ">
                        {agentName}
                      </span>
                      {selectedAgent?.role && (
                        <span className="text-10 leading-tight text-text-tertiary ">
                          {selectedAgent.role}
                        </span>
                      )}
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* Scroll-to-bottom button is rendered by ChatPanel (outside the scroll
          container) so it stays fixed in view.  VirtualMessageList lives
          inside overflow-y-auto and would scroll the button with content. */}
    </>
  );
});
