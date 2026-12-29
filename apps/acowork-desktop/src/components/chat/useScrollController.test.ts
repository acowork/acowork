/**
 * useScrollController — unit tests for the C5 event-driven controller.
 *
 * ADR-050 §7 C5 verification:
 *   - tsc --noEmit: clean (smoke-checked outside)
 *   - Manual tests in §8 acceptance matrix
 *   - Unit tests pin the data-derived flag contract (the only piece
 *     that doesn't need a DOM):
 *       showScrollToBottom = !isNearBottom || !adapter.isAtTail()
 *       showScrollToTop    = !isNearTop || adapter.hasOlder
 *       isAtLatest   = adapter.isAtTail() && !adapter.hasPendingFlush()
 *       jumpToBottom / jumpToTop  delegate to adapter
 *
 * The event-driven pagination trigger (checkEdges via rAF) reads DOM
 * and is covered indirectly: any provider that toggles `isLoading`
 * correctly would dedupe concurrent loads, so we don't need to drive
 * scroll events in unit tests.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import { useScrollController } from "./useScrollController";
import { contentBottomGap } from "../../lib/transcriptBottomSpace";
import type { ChatListAdapterV2 } from "./chatListAdapter";
import type { MessageBlock } from "./messageFolder";

const DUMMY_BLOCK: MessageBlock = {
  blockId: "block-1",
  type: "user",
  items: [],
  rawCount: 1,
  anchorToLatest: false,
  hasFollowUpReply: false,
  isLive: false,
};

function makeMockAdapter(overrides: Partial<ChatListAdapterV2> = {}): ChatListAdapterV2 {
  return {
    blocks: [DUMMY_BLOCK],
    totalBlocks: 1,
    messageOffset: 0,
    messageLimit: 0,
    messageTotal: 0,
    isAtTail: () => true,
    hasPendingFlush: () => false,
    hasOlder: false,
    hasNewer: false,
    isLoading: false,
    loadPrevPage: vi.fn(async () => {}),
    loadNextPage: vi.fn(async () => {}),
    scrollToTop: vi.fn(async () => {}),
    scrollToBottom: vi.fn(async () => {}),
    scrollToPosition: vi.fn(async () => {}),
    subscribe: vi.fn(() => () => {}),
    ...overrides,
  };
}

describe("useScrollController: data-derived flags", () => {
  it("showScrollToBottom=false when not at tail but followMode active (streaming case)", () => {
    // Default state: followMode=true (fresh session starts in follow
    // mode) and isNearBottom=true.  Even when isAtTail() is false (data
    // window hasn't caught up to the live stream), the button stays
    // hidden — the controller will auto-scroll on each liveUpdate.
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(result.current.showScrollToBottom).toBe(false);
  });

  it("showScrollToBottom=true when not at tail and followMode disabled", () => {
    // Once followMode is off, the original isAtTail check applies.
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    // jumpToTop exits follow mode (act() flushes the state update so
    // result.current reflects the post-render value).
    act(() => {
      result.current.jumpToTop();
    });
    expect(result.current.showScrollToBottom).toBe(true);
  });

  it("showScrollToBottom=false when at tail and no pending flush", () => {
    const adapter = makeMockAdapter({ isAtTail: () => true, hasPendingFlush: () => false });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(result.current.showScrollToBottom).toBe(false);
  });

  it("showScrollToBottom=false when at tail with pending flush but near bottom", () => {
    const adapter = makeMockAdapter({ isAtTail: () => true, hasPendingFlush: () => true });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(result.current.showScrollToBottom).toBe(false);
  });

  it("showScrollToBottom=false and showScrollToTop=false when no blocks (empty session)", () => {
    const adapter = makeMockAdapter({ blocks: [], totalBlocks: 0 });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(result.current.showScrollToBottom).toBe(false);
    expect(result.current.showScrollToTop).toBe(false);
  });

  it("showScrollToTop: hasOlder=true always shows; hasOlder=false depends on isNearTop", () => {
    // hasOlder=true → always show (can load older pages)
    const adapter1 = makeMockAdapter({ hasOlder: true });
    const { result: r1 } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter: adapter1,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(r1.current.showScrollToTop).toBe(true);

    // hasOlder=false + initial isNearTop=false (not at top) → show
    // (user is mid-list, can scroll up within current page)
    const adapter2 = makeMockAdapter({ hasOlder: false });
    const { result: r2 } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter: adapter2,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    // isNearTop defaults to false → !isNearTop=true → showScrollToTop=true
    expect(r2.current.showScrollToTop).toBe(true);
  });

  it("isAtLatest() returns true when at tail and no pending flush", () => {
    const adapter = makeMockAdapter({ isAtTail: () => true, hasPendingFlush: () => false });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(result.current.isAtLatest()).toBe(true);
  });

  it("isAtLatest() returns false when not at tail", () => {
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(result.current.isAtLatest()).toBe(false);
  });

  it("isAtLatest() returns false when pending flush (streaming not yet caught up)", () => {
    const adapter = makeMockAdapter({ isAtTail: () => true, hasPendingFlush: () => true });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(result.current.isAtLatest()).toBe(false);
  });
});

describe("useScrollController: jump primitives delegate to adapter", () => {
  it("jumpToBottom calls adapter.scrollToBottom", () => {
    const scrollToBottom = vi.fn(async () => {});
    const adapter = makeMockAdapter({ scrollToBottom });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    act(() => {
      result.current.jumpToBottom();
    });
    expect(scrollToBottom).toHaveBeenCalledTimes(1);
  });

  it("jumpToTop calls adapter.scrollToTop", () => {
    const scrollToTop = vi.fn(async () => {});
    const adapter = makeMockAdapter({ scrollToTop });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    act(() => {
      result.current.jumpToTop();
    });
    expect(scrollToTop).toHaveBeenCalledTimes(1);
  });
});

describe("useScrollController: subscription", () => {
  it("subscribes to adapter on mount, unsubscribes on unmount", () => {
    const unsub = vi.fn();
    const subscribe = vi.fn(() => unsub);
    const adapter = makeMockAdapter({ subscribe });
    const { unmount } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(subscribe).toHaveBeenCalledTimes(1);
    unmount();
    expect(unsub).toHaveBeenCalledTimes(1);
  });

  it("re-subscribes when sessionKey changes", () => {
    const unsub = vi.fn();
    const subscribe = vi.fn(() => unsub);
    const adapter = makeMockAdapter({ subscribe });
    const { rerender } = renderHook(
      ({ sessionKey }) =>
        useScrollController({
          containerRef: { current: null },
          adapter,
          vmlRef: { current: null },
          sessionKey,
          isExecuting: true,

        }),
      { initialProps: { sessionKey: "agent:sess1" } },
    );
    expect(subscribe).toHaveBeenCalledTimes(1);
    expect(unsub).toHaveBeenCalledTimes(0);
    rerender({ sessionKey: "agent:sess2" });
    expect(unsub).toHaveBeenCalledTimes(1);
    expect(subscribe).toHaveBeenCalledTimes(2);
  });
});

describe("useScrollController: data-driven init scroll", () => {
  // Helper: build a vmlRef with the imperative methods the controller calls.
  // `scrollToBottom`/`scrollToBlockId` return true: the controller now reads
  // their return value as "the viewport actually moved", so a bare vi.fn()
  // would silently put every case here on the failed-positioning path (and
  // leave a retry rAF pending).
  function makeMockVml() {
    return {
      current: {
        scrollToBottom: vi.fn(() => true),
        scrollToTop: vi.fn(),
        scrollToIndex: vi.fn(),
        scrollToBlockId: vi.fn(() => true),
        getFirstVisibleBlockIndex: vi.fn(() => null),
        getFirstVisibleBlockId: vi.fn(() => null),
        getLastVisibleBlockIndex: vi.fn(() => null),
        isStreamingBlockInViewport: vi.fn(() => false),
      } as any,
    };
  }

  it("calls scrollToBottom when initialAtBottom=true", () => {
    const vml = makeMockVml();
    const adapter = makeMockAdapter();
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: true,
        initialFirstVisibleBlockId: "block-msg-99",
      }),
    );
    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
    expect(vml.current.scrollToBlockId).not.toHaveBeenCalled();
  });

  it("calls scrollToBlockId when initialAtBottom=false and blockId is set", () => {
    const vml = makeMockVml();
    const adapter = makeMockAdapter();
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: false,
        initialFirstVisibleBlockId: "block-msg-30",
      }),
    );
    expect(vml.current.scrollToBlockId).toHaveBeenCalledWith("block-msg-30", 0);
    expect(vml.current.scrollToBottom).not.toHaveBeenCalled();
  });

  it("forwards the reader's offset INSIDE the block, not just the block id", () => {
    // A block can be an entire explore run; aligning its top is how a restore
    // jumps to the head of the run instead of back to the reader's line.
    const vml = makeMockVml();
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: false,
        initialFirstVisibleBlockId: "block-run-of-90",
        initialBlockOffset: 1240,
      }),
    );
    expect(vml.current.scrollToBlockId).toHaveBeenCalledWith("block-run-of-90", 1240);
  });

  it("falls back to scrollToBottom when atBottom=false and no blockId", () => {
    const vml = makeMockVml();
    const adapter = makeMockAdapter();
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: false,
        initialFirstVisibleBlockId: null,
      }),
    );
    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
    expect(vml.current.scrollToBlockId).not.toHaveBeenCalled();
  });

  it("falls back to scrollToBottom when no initial props (fresh open)", () => {
    const vml = makeMockVml();
    const adapter = makeMockAdapter();
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
  });

  it("does not re-run init scroll when sessionKey changes within an already-initialized session", () => {
    // The reset effect resets initializedRef on sessionKey change, so the
    // next render with new blocks will run init scroll once for the new
    // session.  We verify that within the same session, a re-render with
    // the same blocksLen does not call scrollToBlockId a second time.
    const vml = makeMockVml();
    const adapter = makeMockAdapter();
    const { rerender } = renderHook(
      ({ sessionKey }) =>
        useScrollController({
          containerRef: { current: null },
          adapter,
          vmlRef: vml,
          sessionKey,
          isExecuting: true,

          initialAtBottom: false,
          initialFirstVisibleBlockId: "block-msg-30",
        }),
      { initialProps: { sessionKey: "agent:sess" } },
    );
    expect(vml.current.scrollToBlockId).toHaveBeenCalledTimes(1);
    rerender({ sessionKey: "agent:sess" });
    expect(vml.current.scrollToBlockId).toHaveBeenCalledTimes(1);
  });

  it("falls back to scrollToBottom when scrollToBlockId returns false (block not found)", () => {
    const vml = makeMockVml();
    // Override: scrollToBlockId returns false (block not in loaded page).
    (vml.current.scrollToBlockId as ReturnType<typeof vi.fn>).mockReturnValue(false);
    const adapter = makeMockAdapter();
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: false,
        initialFirstVisibleBlockId: "block-msg-999",
      }),
    );
    expect(vml.current.scrollToBlockId).toHaveBeenCalledWith("block-msg-999", 0);
    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
  });

  it("lands on the fallback block (the turn head) before the tail", () => {
    // A restore loads the saved turn's window, and the fold may name blocks
    // differently there. Falling straight to the tail put the reader at the end
    // of the conversation; the turn head is the honest intermediate target.
    const vml = makeMockVml();
    (vml.current.scrollToBlockId as ReturnType<typeof vi.fn>).mockImplementation(
      (id: string) => id === "block-turn-head",
    );
    const adapter = makeMockAdapter();
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: false,

        initialAtBottom: false,
        initialFirstVisibleBlockId: "block-msg-999",
        resolveFallbackBlockId: () => "block-turn-head",
      }),
    );
    expect(vml.current.scrollToBlockId).toHaveBeenNthCalledWith(1, "block-msg-999", 0);
    expect(vml.current.scrollToBlockId).toHaveBeenNthCalledWith(2, "block-turn-head", 0);
    expect(vml.current.scrollToBottom).not.toHaveBeenCalled();
  });

  it("still reaches the tail when the fallback resolves to nothing", () => {
    const vml = makeMockVml();
    (vml.current.scrollToBlockId as ReturnType<typeof vi.fn>).mockReturnValue(false);
    const adapter = makeMockAdapter();
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: false,

        initialAtBottom: false,
        initialFirstVisibleBlockId: "block-msg-999",
        resolveFallbackBlockId: () => null,
      }),
    );
    expect(vml.current.scrollToBlockId).toHaveBeenCalledTimes(1);
    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
  });
});

describe("useScrollController: followMode auto-follow", () => {
  // Helper: build a vmlRef with scrollToBottom + isStreamingBlockInViewport
  // (the two methods the controller invokes during liveUpdate auto-follow).
  // Returns true from scrollToBottom so init-scroll counts as landed — see
  // the note on makeMockVml above.
  function makeAutoFollowVml() {
    return {
      current: {
        scrollToBottom: vi.fn(() => true),
        scrollToTop: vi.fn(),
        scrollToIndex: vi.fn(),
        scrollToBlockId: vi.fn(() => true),
        getFirstVisibleBlockIndex: vi.fn(() => null),
        getFirstVisibleBlockId: vi.fn(() => null),
        getLastVisibleBlockIndex: vi.fn(() => null),
        isStreamingBlockInViewport: vi.fn(() => false),
      } as any,
    };
  }

  // Helper: build a subscribe mock that captures the callback so we can
  // fire events at will after the useEffect has run.  Synchronously
  // firing inside subscribe() runs DURING render and before effects,
  // which would make init-scroll calls indistinguishable from
  // liveUpdate-triggered calls in the assertions.
  function makeDeferredSubscribe(): {
    subscribe: ReturnType<typeof vi.fn>;
    fire: (event: { type: string }) => void;
  } {
    let cb: ((event: any) => void) | null = null;
    const subscribe = vi.fn((fn: (event: any) => void) => {
      cb = fn;
      return () => {};
    });
    return {
      subscribe,
      fire: (event) => {
        if (!cb) throw new Error("subscribe not yet called");
        cb(event);
      },
    };
  }

  // ── showScrollToBottom behavior ────────────────────────────────────────

  it("fresh session: button hidden even though isAtTail=false (streaming)", () => {
    // Default state — followMode=true (session-reset effect), isNearBottom=true.
    // isAtTail=false simulates pending streaming content not yet in cache.
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    expect(result.current.showScrollToBottom).toBe(false);
  });

  it("jumpToBottom re-enables followMode → button hidden again", () => {
    const scrollToBottom = vi.fn(async () => {});
    const adapter = makeMockAdapter({ isAtTail: () => false, scrollToBottom });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    // Mount effect (contradiction resolver: isAtTail=false + followMode=true)
    // already fired jumpToBottom once — clear it so we only count the
    // explicit jumpToTop/jumpToBottom sequence below.
    scrollToBottom.mockClear();

    // Exit follow mode via jumpToTop
    act(() => {
      result.current.jumpToTop();
    });
    expect(result.current.showScrollToBottom).toBe(true);

    // Click the button → re-enter follow mode.  The explicit jumpToBottom
    // (plus the contradiction resolver re-running on the followMode flip)
    // triggers at least one adapter scroll.
    act(() => {
      result.current.jumpToBottom();
    });
    expect(scrollToBottom).toHaveBeenCalled();
    expect(result.current.showScrollToBottom).toBe(false);
  });

  it("jumpToTop exits followMode", () => {
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    // Default: button hidden (followMode=true, near bottom)
    expect(result.current.showScrollToBottom).toBe(false);

    act(() => {
      result.current.jumpToTop();
    });
    expect(result.current.showScrollToBottom).toBe(true);
  });

  it("session switch resets followMode to true", () => {
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const { result, rerender } = renderHook(
      ({ sessionKey }) =>
        useScrollController({
          containerRef: { current: null },
          adapter,
          vmlRef: { current: null },
          sessionKey,
          isExecuting: true,

        }),
      { initialProps: { sessionKey: "agent:sess1" } },
    );

    // Exit follow mode
    act(() => {
      result.current.jumpToTop();
    });
    expect(result.current.showScrollToBottom).toBe(true);

    // Switch session → followMode resets to true (rerender flushes the
    // sessionKey change effect).
    rerender({ sessionKey: "agent:sess2" });
    expect(result.current.showScrollToBottom).toBe(false);
  });

  // ── liveUpdate auto-scroll behavior ────────────────────────────────────

  it("liveUpdate forces scrollToBottom when followMode active and near bottom", async () => {
    const vml = makeAutoFollowVml();
    const { subscribe, fire } = makeDeferredSubscribe();
    const adapter = makeMockAdapter({ subscribe });
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    // Init-scroll calls scrollToBottom once — clear it so we only count
    // liveUpdate-driven calls.
    vml.current.scrollToBottom.mockClear();

    // Fire liveUpdate AFTER the useEffect has registered (wait one tick).
    await Promise.resolve();
    fire({ type: "liveUpdate" });

    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
  });

  it("liveUpdate does NOT auto-scroll when followMode disabled", async () => {
    const vml = makeAutoFollowVml();
    const { subscribe, fire } = makeDeferredSubscribe();
    const adapter = makeMockAdapter({ subscribe, isAtTail: () => false });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    // Mount effect (contradiction resolver) fires jumpToBottom once because
    // isAtTail=false + followMode=true.  Flush its .then chain first, then
    // exit follow mode.
    await Promise.resolve();
    act(() => {
      result.current.jumpToTop();
    });
    vml.current.scrollToBottom.mockClear();

    fire({ type: "liveUpdate" });

    expect(vml.current.scrollToBottom).not.toHaveBeenCalled();
  });

  it("liveUpdate does NOT auto-scroll after the user scrolls away (followMode cancelled)", async () => {
    const vml = makeAutoFollowVml();
    const { subscribe, fire } = makeDeferredSubscribe();
    // Container reports a large distance from bottom (> EDGE_THRESHOLD_PX).
    const container = {
      scrollTop: 500,
      scrollHeight: 2000,
      clientHeight: 400, // distFromBottom = 2000-500-400 = 1100 > 50
    } as unknown as HTMLDivElement;
    const adapter = makeMockAdapter({ subscribe });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    // User scrolls away: baseline scroll-down, then a scroll-up past the
    // threshold.  The scroll-up cancels followMode.
    act(() => {
      result.current.handleScroll(); // 500 > prev 0 → down, no cancel
    });
    container.scrollTop = 100;
    act(() => {
      result.current.handleScroll(); // 100 < 500 → up, dist 1500 > 50 → cancel
    });

    vml.current.scrollToBottom.mockClear();

    fire({ type: "liveUpdate" });

    expect(vml.current.scrollToBottom).not.toHaveBeenCalled();
  });

  it("a wheel-up inside the tail blank releases auto-follow (no distance can)", async () => {
    const vml = makeAutoFollowVml();
    const { subscribe, fire } = makeDeferredSubscribe();
    const adapter = makeMockAdapter({ subscribe });
    // Resting at the raw end of a 400 px pane. The 1/3-viewport tail blank is
    // 133 px, so `contentBottomGap` is already clamped to 0 — and a 100 px
    // wheel-up stays inside the blank and still measures 0.
    const container = {
      scrollTop: 1600,
      scrollHeight: 2000,
      clientHeight: 400,
    } as unknown as HTMLDivElement;
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    container.scrollTop = 1500;
    act(() => {
      result.current.handleScroll(); // scrollingUp, but distFromBottom is still 0
    });
    vml.current.scrollToBottom.mockClear();
    fire({ type: "liveUpdate" });
    // Documented mechanism of the bug: the distance rule does NOT release
    // follow here, so the next commit would yank the wheel-up back.
    expect(vml.current.scrollToBottom).toHaveBeenCalled();

    act(() => {
      result.current.noteWheelUp(-100);
    });
    vml.current.scrollToBottom.mockClear();
    fire({ type: "liveUpdate" });
    expect(vml.current.scrollToBottom).not.toHaveBeenCalled();
  });

  it("a wheel-down does not release follow", () => {
    const vml = makeAutoFollowVml();
    const { subscribe, fire } = makeDeferredSubscribe();
    const adapter = makeMockAdapter({ subscribe });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    act(() => {
      result.current.noteWheelUp(100);
    });
    vml.current.scrollToBottom.mockClear();
    fire({ type: "liveUpdate" });
    expect(vml.current.scrollToBottom).toHaveBeenCalled();
  });

  it("programmatic scroll-down does not cancel followMode", () => {
    // jumpToBottom's programmatic scroll fires a scroll event while the
    // container is already at (or moving to) the bottom.  Moving DOWN must
    // never cancel followMode — this was the bug where clicking the arrow
    // during streaming made the arrow reappear.
    const adapter = makeMockAdapter();
    const container = {
      scrollTop: 1600,
      scrollHeight: 2000,
      clientHeight: 400, // distFromBottom = 0 ≤ threshold
    } as unknown as HTMLDivElement;
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    act(() => {
      result.current.handleScroll();
    });

    expect(result.current.showScrollToBottom).toBe(false);
  });

  it("user scroll-up away from bottom cancels followMode (arrow reappears)", () => {
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const container = {
      scrollTop: 500,
      scrollHeight: 2000,
      clientHeight: 400,
    } as unknown as HTMLDivElement;
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    // followMode defaults to true → arrow hidden even though !isAtTail.
    expect(result.current.showScrollToBottom).toBe(false);

    // Baseline scroll-down, then scroll-up past the threshold.
    act(() => {
      result.current.handleScroll(); // 500 > prev 0 → down
    });
    container.scrollTop = 100;
    act(() => {
      result.current.handleScroll(); // 100 < 500 → up, dist 1500 > 50 → cancel
    });

    expect(result.current.showScrollToBottom).toBe(true);
  });

  it("session switch does not inherit the old session's scrollTop baseline", () => {
    // Regression: `prevScrollTopRef` is the baseline for handleScroll's
    // "programmatic scrolls only move down" direction test.  Carried across
    // a session switch, the baseline was the OUTGOING session's absolute
    // scrollTop — restoring the new (shorter) session to its bottom then
    // read as a user scroll-up, cancelling followMode stickily (neither
    // liveUpdate following nor the contradiction resolver runs without it).
    const vml = makeAutoFollowVml();
    const { subscribe, fire } = makeDeferredSubscribe();
    const adapter = makeMockAdapter({ subscribe });
    const container = {
      scrollTop: 5000,
      scrollHeight: 6000,
      clientHeight: 400, // dist 1600 — mid-page in the long session
    } as unknown as HTMLDivElement;
    const { result, rerender } = renderHook(
      ({ sessionKey }) =>
        useScrollController({
          containerRef: { current: container },
          adapter,
          vmlRef: vml,
          sessionKey,
          isExecuting: true,

        }),
      { initialProps: { sessionKey: "agent:sess1" } },
    );

    // Session 1: establish the large baseline.
    act(() => {
      result.current.handleScroll(); // 5000 > 0 → down, no cancel
    });

    // Switch to a shorter session whose bottom sits at scrollTop 800.
    // Virtualizer measurement has not fully landed, so distFromBottom is
    // still above the cancel threshold when the restore's scroll event
    // arrives.
    container.scrollTop = 800;
    container.scrollHeight = 1000;
    container.clientHeight = 50; // dist 150 > 50
    rerender({ sessionKey: "agent:sess2" });
    act(() => {
      result.current.handleScroll();
    });

    // followMode must have survived: a liveUpdate still auto-scrolls.
    vml.current.scrollToBottom.mockClear();
    fire({ type: "liveUpdate" });
    expect(vml.current.scrollToBottom).toHaveBeenCalled();
  });

  it("bug repro: click arrow → programmatic scroll → liveUpdate keeps auto-scrolling", async () => {
    const vml = makeAutoFollowVml();
    const { subscribe, fire } = makeDeferredSubscribe();
    // isAtTail=false keeps needsLatestContent constant so the assertions
    // don't depend on rAF-driven isNearBottom state updates (which the
    // test environment never runs).
    const adapter = makeMockAdapter({ subscribe, isAtTail: () => false });
    const container = {
      scrollTop: 500,
      scrollHeight: 2000,
      clientHeight: 400,
    } as unknown as HTMLDivElement;
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    // Mount effect (contradiction resolver: isAtTail=false + followMode=true)
    // fires jumpToBottom once — flush its .then chain and ignore it.
    await Promise.resolve();
    vml.current.scrollToBottom.mockClear();

    // User had scrolled up → followMode cancelled → arrow visible.
    act(() => {
      result.current.handleScroll(); // down baseline
    });
    container.scrollTop = 100;
    act(() => {
      result.current.handleScroll(); // up → cancel
    });
    expect(result.current.showScrollToBottom).toBe(true);

    // Click the arrow → jumpToBottom → followMode re-enabled.
    act(() => {
      result.current.jumpToBottom();
    });
    await Promise.resolve(); // flush adapter.scrollToBottom().then → vml.scrollToBottom

    // The programmatic scroll to the bottom fires a scroll event (scrollTop
    // moves DOWN).  This must NOT cancel followMode.
    container.scrollTop = 1600;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(false);

    // New stream content arrives → auto-scroll must still fire.
    vml.current.scrollToBottom.mockClear();
    fire({ type: "liveUpdate" });
    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
  });

  it("contradiction resolver: followMode + needsLatestContent triggers jumpToBottom", async () => {
    // isAtTail=false keeps needsLatestContent=true; followMode defaults to
    // true → the resolver must resolve the contradiction by jumping.
    const scrollToBottom = vi.fn(async () => {});
    const vml = makeAutoFollowVml();
    const adapter = makeMockAdapter({ isAtTail: () => false, scrollToBottom });
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    await act(async () => {});

    expect(scrollToBottom).toHaveBeenCalled();
  });

  // ── followMode re-arm (symmetric path) ──────────────────────────────

  // Container preset: simulates a session that's been scrolled up.  The
  // baseline "previous" scrollTop is what the controller's
  // prevScrollTopRef last saw — set it explicitly so the direction
  // detection is unambiguous.
  function makeScrolledContainer(scrollTop: number) {
    return {
      scrollTop,
      scrollHeight: 2000,
      clientHeight: 400, // distFromBottom = 2000 - scrollTop - 400
    } as unknown as HTMLDivElement;
  }

  it("user scroll-up then scroll-down into bottom zone re-arms followMode", () => {
    // Bug: a single scroll-up → scroll-down cycle used to leave followMode
    // stuck false, so new messages stopped auto-scrolling even though the
    // user was visually at the tail.  The symmetric re-arm path in
    // handleScroll fixes this.
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const container = makeScrolledContainer(1600); // initially at bottom
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    // Mount: container.scrollTop=1600, followMode=true.
    // First handleScroll establishes the prevScrollTopRef baseline.
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(false);

    // User scrolls up past the threshold (60 > 50): followMode cancels.
    container.scrollTop = 60;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(true);

    // User scrolls back down into the bottom zone (1590 ≤ 50 from
    // bottom): followMode re-arms — because this is INPUT, which is what the
    // scroll handler requires of a re-arm (a programmatic reposition must not
    // re-arm it; see the case below).
    act(() => {
      result.current.noteViewportInteraction();
    });
    container.scrollTop = 1590;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(false);
  });

  it("a scroll-up that coincides with a content-height change does not release followMode", () => {
    // The reported bug: while a reply streamed, scrollTop moved up with no
    // reader input — the browser clamps it up when a streaming row gets
    // shorter, and the virtualizer shifts it up when it re-measures a row
    // above the viewport.  Both released followMode mid-stream, after which
    // the contradiction resolver stood down and the transcript rested above
    // the tail with the arrow lit while the content kept growing.
    const adapter = makeMockAdapter({ isAtTail: () => true });
    const container = makeScrolledContainer(1600); // 2000 - 1600 - 400 = 0 gap
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,
      }),
    );
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(false);

    // Content shrinks 300 px and a re-measured row shifts the offset up 600:
    // 1700 - 1000 - 400 = 300 px above the last row, so the distance rule
    // alone would have released followMode.
    container.scrollHeight = 1700;
    container.scrollTop = 1000;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(false);
  });

  it("a PROGRAMMATIC landing near the bottom does not re-arm followMode", () => {
    // The reported bug: clicking up the rail a few times suddenly scrolled the
    // transcript to the bottom. A rail click repositions the viewport without the
    // reader scrolling — the window swap can leave the offset inside the bottom
    // zone — and re-arming auto-follow there makes the next content event yank
    // them to the tail of a conversation they were walking back through.
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const container = makeScrolledContainer(1600);
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,
      }),
    );
    act(() => {
      result.current.handleScroll();
    });
    // The reader leaves the tail.
    container.scrollTop = 60;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(true);
    // … and then a position is chosen for them (no input event).
    container.scrollTop = 1590;
    act(() => {
      result.current.handleScroll();
    });
    // Still not following: the arrow stays, and the reader stays put.
    expect(result.current.showScrollToBottom).toBe(true);
  });

  it("leaveFollowMode stops following even with the viewport at the bottom", () => {
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const container = makeScrolledContainer(1600);
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,
      }),
    );
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(false);
    // A rail click: the reader chose a place in the history.
    act(() => {
      result.current.leaveFollowMode();
    });
    // The click's own scroll events land near the bottom; they must not re-arm.
    container.scrollTop = 1590;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(true);
  });

  it("scroll-up exactly at threshold (50px) does NOT cancel followMode", () => {
    // Edge case: distFromBottom === EDGE_THRESHOLD_PX.  The check uses
    // `> threshold` (strict), so the boundary stays in follow mode.
    // The distance is measured to the LAST ROW: this 400px viewport keeps a
    // third of itself (133px) blank below it, so the last row bottoms out at
    // 1467 and the band sits 50px above THAT — 50px above the container's own
    // max would be inside the blank, where there is nothing to scroll away
    // from.
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const container = makeScrolledContainer(1417); // 50px above the last row
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    act(() => {
      result.current.handleScroll();
    });
    // First scroll event establishes the baseline; followMode stays true.
    expect(result.current.showScrollToBottom).toBe(false);

    // Scroll up 1px: distFromBottom becomes 51 > 50 → cancel.
    container.scrollTop = 1416;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(true);
  });

  it("scroll-down outside bottom zone does NOT re-arm followMode", () => {
    // Re-arm only fires when the user has scrolled DOWN *into* the
    // bottom zone.  Scrolling down while still far from the bottom
    // (e.g. user is reading mid-page and nudges the wheel) must not
    // hijack followMode back to true.
    const adapter = makeMockAdapter({ isAtTail: () => false });
    const container = makeScrolledContainer(1600); // start at bottom
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    // Baseline establishes the prevScrollTopRef.
    act(() => {
      result.current.handleScroll();
    });

    // Scroll up past the threshold so followMode is genuinely off.
    container.scrollTop = 60;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(true);

    // Scroll down to mid-page (distFromBottom = 2000-500-400 = 1100):
    // direction is DOWN, but the user is nowhere near the tail.
    container.scrollTop = 500;
    act(() => {
      result.current.handleScroll();
    });
    // followMode stays false because the re-arm path is gated on nearBottom.
    expect(result.current.showScrollToBottom).toBe(true);
  });

  it("liveUpdate keeps auto-scrolling after followMode is re-armed by returning to bottom", async () => {
    // End-to-end smoke: scroll-up → arrow visible → scroll-down into
    // bottom → re-arm → liveUpdate forces scrollToBottom again.
    const vml = makeAutoFollowVml();
    const { subscribe, fire } = makeDeferredSubscribe();
    const adapter = makeMockAdapter({ subscribe, isAtTail: () => false });
    const container = makeScrolledContainer(1600);
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    // Baseline.
    act(() => {
      result.current.handleScroll();
    });
    // Scroll up past threshold → arrow appears, followMode off.
    container.scrollTop = 60;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(true);
    vml.current.scrollToBottom.mockClear();

    // Scroll back down into bottom zone → arrow hides, followMode on.
    act(() => {
      result.current.noteViewportInteraction();
    });
    container.scrollTop = 1590;
    act(() => {
      result.current.handleScroll();
    });
    expect(result.current.showScrollToBottom).toBe(false);

    // New stream content arrives → auto-scroll fires again.
    fire({ type: "liveUpdate" });
    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
  });

  describe("useScrollController: following is EXECUTING-only", () => {
    // The reported bug this gate exists for: an idle session, left scrolled a
    // few lines up, is re-opened.  The adapter grows the transcript while it
    // restores (page loads, fold rebuilds, late measurements) and every growth
    // fired `liveUpdate` -> `scrollToBottom()`, so the reader ended up pinned
    // to the tail instead of where they left off.  Only an executing session
    // has output to follow.
    it("does not follow content growth in an idle session", async () => {
      const vml = makeAutoFollowVml();
      const { subscribe, fire } = makeDeferredSubscribe();
      const adapter = makeMockAdapter({ subscribe });
      renderHook(() =>
        useScrollController({
          containerRef: { current: null },
          adapter,
          vmlRef: vml,
          sessionKey: "agent:sess",
          isExecuting: false,
        }),
      );
      vml.current.scrollToBottom.mockClear();
      await Promise.resolve();

      // Three restoration batches, as an idle restore produces.
      fire({ type: "liveUpdate" });
      fire({ type: "liveUpdate" });
      fire({ type: "liveUpdate" });

      expect(vml.current.scrollToBottom).not.toHaveBeenCalled();
    });

    it("follows again the moment the session starts executing", async () => {
      const vml = makeAutoFollowVml();
      const { subscribe, fire } = makeDeferredSubscribe();
      const adapter = makeMockAdapter({ subscribe });
      const { rerender } = renderHook(
        ({ isExecuting }) =>
          useScrollController({
            containerRef: { current: null },
            adapter,
            vmlRef: vml,
            sessionKey: "agent:sess",
            isExecuting,
          }),
        { initialProps: { isExecuting: false } },
      );
      await Promise.resolve();
      vml.current.scrollToBottom.mockClear();

      fire({ type: "liveUpdate" });
      expect(vml.current.scrollToBottom).not.toHaveBeenCalled();

      // The reader sends a message: same session key, now executing.
      rerender({ isExecuting: true });
      fire({ type: "liveUpdate" });
      expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
    });
  });

});

describe("useScrollController: viewport fill", () => {
  // Regression: after scrollToTop REPLACES the cache with only the head
  // page, if that page folds to fewer pixels than the viewport the pane has
  // no overflow: no scroll event ever fires, the edge checks stop, and the
  // user is stuck (no scrollbar, wheel dead, the rest of the history
  // unreachable).  The fill effect re-runs the edge check on every
  // content / cache change so the next page is pulled deterministically.
  const flushRaf = () =>
    act(async () => {
      await new Promise<void>((r) => requestAnimationFrame(() => r()));
    });

  it("loads the next page when the loaded window is shorter than the pane", async () => {
    const container = {
      scrollTop: 0,
      scrollHeight: 300, // < clientHeight → no overflow
      clientHeight: 600,
    } as unknown as HTMLDivElement;
    const loadNextPage = vi.fn(async () => {});
    const adapter = makeMockAdapter({ hasNewer: true, hasOlder: false, loadNextPage });

    renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    await flushRaf();
    expect(loadNextPage).toHaveBeenCalled();
  });

  it("keeps filling when the range is only a sliver (past the edge threshold, far from a viewport)", async () => {
    // Live repro: after scrollToTop the window held 6 folded blocks = 753px
    // in a 600px pane.  distFromBottom (153) already exceeded
    // EDGE_THRESHOLD_PX (50), so the edge branch stopped filling — the user
    // was left with a 153px range: a thumb covering ~80% of the 6px track
    // (reads as "no scrollbar"), one wheel notch and stuck.  The fill rule
    // must keep going until the range is worth scrolling.
    const container = {
      scrollTop: 0,
      scrollHeight: 753,
      clientHeight: 600,
    } as unknown as HTMLDivElement;
    const loadNextPage = vi.fn(async () => {});
    const adapter = makeMockAdapter({ hasNewer: true, hasOlder: false, loadNextPage });

    renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    await flushRaf();
    expect(loadNextPage).toHaveBeenCalled();
  });

  it("does not over-fetch when the loaded window already overflows the pane", async () => {
    const container = {
      scrollTop: 0,
      scrollHeight: 2000, // > clientHeight → scrollable, user at top
      clientHeight: 600,
    } as unknown as HTMLDivElement;
    const loadNextPage = vi.fn(async () => {});
    const loadPrevPage = vi.fn(async () => {});
    const adapter = makeMockAdapter({
      hasNewer: true,
      hasOlder: false,
      loadNextPage,
      loadPrevPage,
    });

    renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    await flushRaf();
    expect(loadNextPage).not.toHaveBeenCalled();
    expect(loadPrevPage).not.toHaveBeenCalled();
  });

  it("never fill-loads into a zero-height pane", async () => {
    // Regression: a collapsed/hidden pane measures clientHeight 0, so
    // scrollHeight >= clientHeight is ALWAYS true and the fill loop kept
    // pulling every older page — each page a full transcript re-render on
    // the shared main thread.  Opening a workspace tab while a session
    // streamed froze the window for tens of seconds this way.
    const container = {
      scrollTop: 0,
      scrollHeight: 0,
      clientHeight: 0,
    } as unknown as HTMLDivElement;
    const loadPrevPage = vi.fn(async () => {});
    const adapter = makeMockAdapter({ hasOlder: true, loadPrevPage });
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );
    // Leave follow mode so the fill branch (not follow) is what runs.
    act(() => {
      result.current.jumpToTop();
    });
    for (let i = 0; i < 10; i++) await flushRaf();
    expect(loadPrevPage).not.toHaveBeenCalled();
  });

  it("keeps pulling past the old 10-page budget while a long explore run is still truncated", async () => {
    // Regression: pagination is measured in RAW JSONL entries, but the UI
    // folds a whole thought/tool_call/tool_result run into ONE explore
    // block whose rendered height is CAPPED (ExploreBlock scrolls its
    // content internally).  Pulling the rest of that run therefore adds
    // hundreds of entries and ZERO pixels, so a page-count budget stops
    // exactly while the rule is still doing useful work.  The old budget
    // (10 pages = 500 entries) expired mid-run on the 617-entry explore
    // found in real session logs, and because tripping it `return`ed out of
    // checkEdges AHEAD of the edge branches, the remaining history became
    // unreachable in a pane that still had no scroll range — i.e. no user
    // scroll event could ever re-arm pagination.  The session looked
    // "loaded but not full screen" with `hasOlder` still true.
    const PAGE = 50;
    const TOTAL = 617;
    let offset = TOTAL - PAGE; // a bare tail page, starting mid-run
    let fire: (event: { type: string }) => void = () => {};
    const loadPrevPage = vi.fn(async () => {
      offset = Math.max(0, offset - PAGE);
      fire({ type: "pageLoaded", direction: "prev", offset, limit: PAGE, total: TOTAL });
    });
    const adapter = {
      ...makeMockAdapter({ loadPrevPage }),
      subscribe: (cb: (e: any) => void) => { fire = cb; return () => {}; },
      get messageOffset() { return offset; },
      get messageLimit() { return TOTAL - offset; },
      get hasOlder() { return offset > 0; },
      hasNewer: false,
      // The pane never overflows: the single explore block is height-capped
      // no matter how many entries fold into it.
    } as unknown as ChatListAdapterV2;
    const container = {
      scrollTop: 0,
      scrollHeight: 180,
      clientHeight: 600,
    } as unknown as HTMLDivElement;

    renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    // 12 walks 567 → 0.  Allow headroom so the loop must stop on its own.
    for (let i = 0; i < 20; i++) await flushRaf();

    expect(offset).toBe(0);
    expect(loadPrevPage.mock.calls.length).toBeGreaterThan(10);
    // Terminates on exhausted data, not on a budget: no 13th request.
    await flushRaf();
    expect(loadPrevPage.mock.calls.length).toBe(12);
  });

  it("issues at most one fill load per window state when the adapter makes no progress", async () => {
    // The runaway guard is a PROGRESS guard, not a page count.  A load that
    // did not move the cursor (no-op, duplicate response, failure) must not
    // be retried once per frame forever, and the near-top edge branch must
    // not sneak a second request in — an under-filled pane pins scrollTop
    // at 0, so "near an edge" is not a user-driven signal there.
    const loadPrevPage = vi.fn(async () => {});
    const adapter = makeMockAdapter({ hasOlder: true, hasNewer: false, loadPrevPage });
    const container = {
      scrollTop: 0,
      scrollHeight: 180,
      clientHeight: 600,
    } as unknown as HTMLDivElement;

    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: { current: null },
        sessionKey: "agent:sess",
        isExecuting: true,

      }),
    );

    for (let i = 0; i < 5; i++) await flushRaf();
    act(() => { result.current.handleScroll(); });
    expect(loadPrevPage).toHaveBeenCalledTimes(1);
  });
});

/**
 * Positioning contract (init scroll).
 *
 * The one-shot `initializedRef` gate must be consumed only when a scroll
 * actually LANDS, and `isPositioned()` must tell the truth to ChatPanel's
 * snapshot writer.  Both matter because a nav-back remount can race the
 * virtualizer attaching its scroll element: `scrollToBottom()` then moves
 * nothing, and if that counted as success ChatPanel would persist the
 * untouched scroll-top-0 viewport as the session's reading position —
 * latching the session to the top for every later visit.
 */
describe("useScrollController: isPositioned() reflects real positioning", () => {
  function makeVmlReturning(ok: boolean) {
    return {
      current: {
        scrollToBottom: vi.fn(() => ok),
        scrollToTop: vi.fn(),
        scrollToIndex: vi.fn(),
        scrollToBlockId: vi.fn(() => ok),
        getFirstVisibleBlockIndex: vi.fn(() => null),
        getFirstVisibleBlockId: vi.fn(() => null),
        getLastVisibleBlockIndex: vi.fn(() => null),
        isStreamingBlockInViewport: vi.fn(() => false),
      } as any,
    };
  }

  const flushRaf = () =>
    act(async () => {
      await new Promise<void>((r) => requestAnimationFrame(() => r()));
    });

  it("true once the requested scroll lands", () => {
    const vml = makeVmlReturning(true);
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: true,
      }),
    );
    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
    expect(result.current.isPositioned()).toBe(true);
  });

  it("false while every scroll attempt no-ops (remount race)", () => {
    const vml = makeVmlReturning(false);
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: true,
      }),
    );
    // ChatPanel refuses to write a snapshot while this is false, so the
    // session keeps its previous (real) restore target instead of latching
    // to the top.
    expect(result.current.isPositioned()).toBe(false);
  });

  it("retries across frames instead of giving up after one attempt", async () => {
    const vml = makeVmlReturning(false);
    renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: true,
      }),
    );
    await flushRaf();
    await flushRaf();
    // An idle session produces no further commit, so recovery can only come
    // from the retry loop — one attempt would silently leave it at the top.
    expect(vml.current.scrollToBottom.mock.calls.length).toBeGreaterThanOrEqual(2);
  });

  it("counts the blockId fallback at bottom as positioned", () => {
    // Compaction can delete the block the user was reading; the controller
    // must not strand them mid-list.
    const base = makeVmlReturning(true).current;
    const vml = { current: { ...base, scrollToBlockId: vi.fn(() => false) } as any };
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: false,
        initialFirstVisibleBlockId: "block-removed",
      }),
    );
    expect(vml.current.scrollToBlockId).toHaveBeenCalledWith("block-removed", 0);
    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
    expect(result.current.isPositioned()).toBe(true);
  });

  it("does not stall pagination when positioning fails", async () => {
    // The two flags are deliberately separate: initializedRef ("attempted")
    // gates edge detection, positionedRef ("landed") gates the snapshot
    // writer.  Conflating them would hold loadPrevPage dead for the whole
    // retry window on every session whose list mounts late.
    const loadPrevPage = vi.fn(async () => {});
    const adapter = makeMockAdapter({ hasOlder: true, loadPrevPage });
    const container = {
      scrollTop: 0,
      scrollHeight: 2000,
      clientHeight: 400,
    } as unknown as HTMLDivElement;
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter,
        vmlRef: makeVmlReturning(false),
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: true,
      }),
    );

    act(() => {
      result.current.handleScroll();
    });
    await flushRaf();

    expect(result.current.isPositioned()).toBe(false);
    expect(loadPrevPage).toHaveBeenCalled();
  });

  it("recovers when the imperative handle appears after the first pass", async () => {
    // Regression: the init-scroll effect used to bail out on a null handle
    // AFTER consuming `initializedRef`.  Since that gate is one-shot per
    // session, the effect never re-ran, so a late-mounting VML left the
    // session unpositioned forever and permanently disabled the snapshot
    // writer.  The retry loop must cover the null-handle case too.
    const vmlRef = { current: null } as { current: any | null };
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter: makeMockAdapter(),
        vmlRef,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: true,
      }),
    );
    expect(result.current.isPositioned()).toBe(false);

    // VML mounts on a later frame.
    const vml = makeVmlReturning(true);
    vmlRef.current = vml.current;
    await flushRaf();

    expect(vml.current.scrollToBottom).toHaveBeenCalled();
    expect(result.current.isPositioned()).toBe(true);
  });

  it("keeps retrying across a data change during the retry window", async () => {
    // The retry loop is owned by the SESSION, not by one render pass.  A
    // blocksLen change re-runs the init-scroll effect, whose body then
    // returns early on `initializedRef`; if that re-run had also torn down
    // the pending loop, positioning would be abandoned exactly when new
    // content keeps arriving (streaming, page loads).
    const vml = makeVmlReturning(false);
    const { rerender } = renderHook(
      ({ count }: { count: number }) =>
        useScrollController({
          containerRef: { current: null },
          adapter: makeMockAdapter({
            blocks: Array.from({ length: count }, (_, i) => ({
              ...DUMMY_BLOCK,
              blockId: `block-${i}`,
            })),
          }),
          vmlRef: vml,
          sessionKey: "agent:sess",
          isExecuting: true,

          initialAtBottom: true,
        }),
      { initialProps: { count: 1 } },
    );

    await flushRaf();
    const afterFrame1 = vml.current.scrollToBottom.mock.calls.length;
    expect(afterFrame1).toBeGreaterThanOrEqual(2);

    rerender({ count: 2 });
    await flushRaf();

    // Still polling after the re-render — the loop survived it.
    expect(vml.current.scrollToBottom.mock.calls.length).toBeGreaterThan(afterFrame1);
  });

  it("gives up at the deadline instead of polling forever", async () => {
    let now = 0;
    const nowSpy = vi.spyOn(performance, "now").mockImplementation(() => now);
    try {
      const vml = makeVmlReturning(false);
      const { result } = renderHook(() =>
        useScrollController({
          containerRef: { current: null },
          adapter: makeMockAdapter(),
          vmlRef: vml,
          sessionKey: "agent:sess",
          isExecuting: true,

          initialAtBottom: true,
        }),
      );
      const first = vml.current.scrollToBottom.mock.calls.length;

      // Jump past INIT_SCROLL_MAX_MS and give the loop one more frame.
      now = 10_000;
      await flushRaf();

      expect(vml.current.scrollToBottom.mock.calls.length).toBe(first + 1);
      expect(result.current.isPositioned()).toBe(false);

      // No further frames are scheduled: the loop is done.
      const settled = vml.current.scrollToBottom.mock.calls.length;
      await flushRaf();
      await flushRaf();
      expect(vml.current.scrollToBottom.mock.calls.length).toBe(settled);
    } finally {
      nowSpy.mockRestore();
    }
  });

  it("noteViewportInteraction() makes the view recordable and stops the loop", async () => {
    // A session whose init-scroll gave up must not stay permanently
    // un-snapshottable: once the user scrolls somewhere themselves, that IS
    // a reading position worth persisting.  Their input also has to end the
    // retry loop, or the next attempt yanks the viewport back to the tail.
    const vml = makeVmlReturning(false);
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: null },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: true,
      }),
    );
    expect(result.current.isPositioned()).toBe(false);

    act(() => {
      result.current.noteViewportInteraction();
    });
    expect(result.current.isPositioned()).toBe(true);

    const calls = vml.current.scrollToBottom.mock.calls.length;
    await flushRaf();
    await flushRaf();
    expect(vml.current.scrollToBottom.mock.calls.length).toBe(calls);
  });

  it("does not record an interaction at the unpositioned origin as a reading position", () => {
    // The hole noteViewportInteraction must not re-open: positioning failed,
    // so the list sits at scrollTop 0.  A stray click there is not "where the
    // user was reading" — recording it would latch the session to the top on
    // every later visit, which is the exact symptom being fixed.
    const container = { scrollTop: 0 } as unknown as HTMLDivElement;
    const vml = makeVmlReturning(false);
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: container },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: true,

        initialAtBottom: true,
      }),
    );
    expect(result.current.isPositioned()).toBe(false);

    act(() => {
      result.current.noteViewportInteraction();
    });

    // Still not recordable — ChatPanel will therefore keep this session's
    // previous snapshot instead of persisting the bogus top position.
    expect(result.current.isPositioned()).toBe(false);

    // Once the viewport actually moves, the same interaction does open it up.
    container.scrollTop = 640;
    act(() => {
      result.current.noteViewportInteraction();
    });
    expect(result.current.isPositioned()).toBe(true);
  });

  it("still positions the session when the user interacts before data lands", () => {
    // Interaction marks the view recordable; it must NOT be read as "the
    // viewport is already where it should be".  A click or wheel over an
    // empty, still-loading viewport happens all the time — the init scroll
    // still owes that session its restore.
    const vml = makeVmlReturning(true);
    const { rerender, result } = renderHook(
      ({ count }: { count: number }) =>
        useScrollController({
          containerRef: { current: null },
          adapter: makeMockAdapter({
            blocks: Array.from({ length: count }, (_, i) => ({
              ...DUMMY_BLOCK,
              blockId: `block-${i}`,
            })),
          }),
          vmlRef: vml,
          sessionKey: "agent:sess",
          isExecuting: true,

          initialAtBottom: true,
        }),
      { initialProps: { count: 0 } },
    );

    act(() => {
      result.current.noteViewportInteraction();
    });
    rerender({ count: 3 });

    expect(vml.current.scrollToBottom).toHaveBeenCalled();
    expect(result.current.isPositioned()).toBe(true);
  });

  it("resets positioning when the session changes", () => {
    // positionedRef is per-session.  Without the reset, the flag set by
    // session A would let session B's never-positioned (scroll-top-0)
    // viewport be snapshotted as B's reading position — the original latch.
    const vml = makeVmlReturning(true);
    const { rerender, result } = renderHook(
      ({ sessionKey }: { sessionKey: string }) =>
        useScrollController({
          containerRef: { current: null },
          adapter: makeMockAdapter(),
          vmlRef: vml,
          sessionKey,
          isExecuting: true,

          initialAtBottom: true,
        }),
      { initialProps: { sessionKey: "agent:sess" } },
    );
    expect(result.current.isPositioned()).toBe(true);

    // B cannot be positioned (every scroll no-ops), so the flag must be back
    // to false — proving A's true did not leak across the session switch.
    vml.current.scrollToBottom.mockImplementation(() => false);
    rerender({ sessionKey: "agent:sess2" });

    expect(result.current.isPositioned()).toBe(false);
  });
});

/**
 * The viewport must still be at the tail after the LAYOUT settles, not only at
 * the instant the restore landed: rows re-measure, images and Mermaid blocks
 * paint, folds open, and the pane itself resizes (the trailing blank is a
 * percentage of it).  None of those change `adapter.blocks`, so neither the
 * init-scroll nor the liveUpdate follow ever sees them — that is the "restored
 * at the bottom, then the last message is cut off" report.
 */
describe("useScrollController: a height change re-pins the tail", () => {
  const observers: ResizeObserverCallback[] = [];
  class TestResizeObserver {
    constructor(callback: ResizeObserverCallback) {
      observers.push(callback);
    }
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
  }

  beforeEach(() => {
    observers.length = 0;
    vi.stubGlobal("ResizeObserver", TestResizeObserver as unknown as typeof ResizeObserver);
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    document.body.innerHTML = "";
  });

  /** A jsdom box with the three scroll metrics jsdom never computes. */
  function makeContainer(clientHeight: number, scrollHeight: number) {
    const metrics = { clientHeight, scrollHeight, scrollTop: 0 };
    const el = document.createElement("div");
    for (const prop of ["clientHeight", "scrollHeight", "scrollTop"] as const) {
      Object.defineProperty(el, prop, {
        get: () => metrics[prop],
        set: (value: number) => {
          metrics[prop] = value;
        },
        configurable: true,
      });
    }
    document.body.appendChild(el);
    return { el, metrics };
  }

  const flushRaf = () =>
    act(async () => {
      await new Promise<void>((r) => requestAnimationFrame(() => r()));
    });

  /** Report a layout change the way the observer would. */
  const fireResize = () =>
    act(() => {
      for (const callback of [...observers]) callback([], {} as ResizeObserver);
    });

  function makePinVml(metrics: { clientHeight: number; scrollHeight: number; scrollTop: number }) {
    return {
      current: {
        // Lands where the real one lands: `getMaxScrollOffset()`, the DOM
        // bottom — the last row AND the 1/3 blank under it (so
        // contentBottomGap reads 0 as well).
        scrollToBottom: vi.fn(() => {
          metrics.scrollTop = metrics.scrollHeight - metrics.clientHeight;
          return true;
        }),
        scrollToTop: vi.fn(),
        scrollToIndex: vi.fn(),
        scrollToBlockId: vi.fn(() => true),
        getFirstVisibleBlockIndex: vi.fn(() => null),
        getFirstVisibleBlockId: vi.fn(() => null),
        getLastVisibleBlockIndex: vi.fn(() => null),
        isStreamingBlockInViewport: vi.fn(() => false),
      } as any,
    };
  }

  /**
   * Let the mount-time rAF work (edge check, init-scroll convergence) finish,
   * then forget its calls: what is asserted afterwards is the re-pin alone.
   */
  async function settle(vml: { current: { scrollToBottom: unknown } }) {
    await flushRaf();
    await flushRaf();
    (vml.current.scrollToBottom as ReturnType<typeof vi.fn>).mockClear();
  }

  it("re-pins when the content grows after an idle restore (gap back to 0)", async () => {
    const { el, metrics } = makeContainer(600, 2000);
    const vml = makePinVml(metrics);
    renderHook(() =>
      useScrollController({
        containerRef: { current: el },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: false,
        initialAtBottom: true,
      }),
    );
    expect(contentBottomGap(el)).toBe(0);
    await settle(vml);

    // A row measured taller / an image painted: the DATA did not change.
    metrics.scrollHeight = 2400;
    fireResize();
    await flushRaf();

    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
    expect(contentBottomGap(el)).toBe(0);
  });

  it("re-pins when the pane itself is resized (the blank is a percentage of it)", async () => {
    const { el, metrics } = makeContainer(600, 2000);
    const vml = makePinVml(metrics);
    renderHook(() =>
      useScrollController({
        containerRef: { current: el },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: false,
        initialAtBottom: true,
      }),
    );
    await settle(vml);

    metrics.clientHeight = 900;
    metrics.scrollHeight = 2300;
    fireResize();
    await flushRaf();

    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
    expect(contentBottomGap(el)).toBe(0);
  });

  it("stops re-pinning once the reader takes the viewport (wheel / pointer-down)", async () => {
    const { el, metrics } = makeContainer(600, 2000);
    const vml = makePinVml(metrics);
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: el },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: false,
        initialAtBottom: true,
      }),
    );
    await settle(vml);

    act(() => result.current.noteViewportInteraction());
    metrics.scrollHeight = 2400;
    fireResize();
    await flushRaf();

    // A fold they opened, or selected text: never yank them back to the tail.
    expect(vml.current.scrollToBottom).not.toHaveBeenCalled();
  });

  it("re-pins a drift that raises no resize at all (a scroll event alone)", async () => {
    // The virtualizer's own offset adjustments shift `scrollTop` when a row
    // above the viewport is re-measured — a scroll event, no height change on
    // anything observed.  `contentBottomGap` still reads 0 there (the drift is
    // inside the trailing blank), so only a bottom-distance test sees it.
    const { el, metrics } = makeContainer(600, 2000);
    const vml = makePinVml(metrics);
    const { result } = renderHook(() =>
      useScrollController({
        containerRef: { current: el },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: false,
        initialAtBottom: true,
      }),
    );
    await settle(vml);

    metrics.scrollTop -= 150;
    act(() => result.current.handleScroll());
    await flushRaf();
    await flushRaf();

    expect(vml.current.scrollToBottom).toHaveBeenCalledTimes(1);
    expect(metrics.scrollTop).toBe(metrics.scrollHeight - metrics.clientHeight);
  });

  it("does not yank an idle session restored into the middle of the history", async () => {    // followMode is ON by default for a restored session even when the restore
    // targets an old block, so the re-pin must not fire on the page load / late
    // measurement that follows it — that is the "it jumped to the end" report.
    const { el, metrics } = makeContainer(600, 2000);
    const vml = makePinVml(metrics);
    renderHook(() =>
      useScrollController({
        containerRef: { current: el },
        adapter: makeMockAdapter(),
        vmlRef: vml,
        sessionKey: "agent:sess",
        isExecuting: false,
        initialAtBottom: false,
        initialFirstVisibleBlockId: "block-1",
      }),
    );
    expect(vml.current.scrollToBlockId).toHaveBeenCalled();
    await settle(vml);

    metrics.scrollHeight = 2400;
    fireResize();
    await flushRaf();

    expect(vml.current.scrollToBottom).not.toHaveBeenCalled();
  });
});
