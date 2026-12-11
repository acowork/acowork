/**
 * chatListAdapter - The v2 ChatListAdapter: data-driven contract between
 * chatStore + chatAdapterStore and VirtualMessageList.
 *
 * ADR-050 C3 — replaces the v1 `useChatListAdapter.ts` (ADR-041) with a
 * structure that:
 *
 *   1. Owns a per-(agentId, sessionId) singleton store built on the
 *      `useSyncExternalStore` pattern.  Multiple components can share
 *      the same adapter instance without Context plumbing.
 *
 *   2. Exposes `blocks` as the single data source for VML.  `blocks` is
 *      a derived value: `foldMessages(history ++ liveBuffer atTail)`,
 *      with `isLive: true` on every block that contains at least one
 *      entry from chatAdapterStore's liveBuffer.
 *
 *   3. Exposes 7 UI primitives: `loadPrevPage / loadNextPage /
 *      scrollToTop / scrollToBottom / scrollToPosition / isAtTail /
 *      hasPendingFlush`.  No `jumpToLatest / jumpToOldest` aliases.
 *
 *   4. Exposes a `subscribe(cb)` API that emits `liveUpdate /
 *      pageLoaded / flushAvailable` events.  Replaces the v1 model's
 *      `jumpTarget` + `clearJumpTarget` ad-hoc signaling.
 *
 *   5. No scroll-position state lives in the adapter itself; the scroll
 *      controller (C4) is the single layer that reads DOM and drives
 *      scroll-side effects via adapter queries (isAtTail / hasOlder).
 *
 * Why a separate file
 * -------------------
 * v1 (`useChatListAdapter.ts`) is still consumed by ChatPanel /
 * VirtualMessageList in C2 — C3 can't replace it without a coordinated
 * consumer migration.  This file lands the v2 implementation behind a
 * new export; C5 will switch consumers to v2 and the v1 file will be
 * deleted.
 */
import { useMemo, useSyncExternalStore } from "react";
import { useChatStore, expandWindowToTurnBoundary } from "../../stores/chatStore";
import {
  type ChatAdapterEvent,
  type LiveBuffer,
  subscribeChatAdapter,
  getLiveBuffer,
  releaseAdapterSession,
} from "./chatAdapterStore";
import { foldMessages, type MessageBlock } from "./messageFolder";
import { EMPTY_LEDGER, type TurnLedger } from "./turnLedger";
import { DeliverablesMemo } from "../../lib/deriveDeliverables";
import type { ChatMessage } from "../../lib/types";
import { isAtTail } from "../../lib/paginationUtils";

// ── Constants ──────────────────────────────────────────────────────────────

const PAGINATION_PAGE_SIZE = 50;
const EMPTY_BLOCKS: readonly MessageBlock[] = Object.freeze([]);
/** Stable empty row window — a session with no cache must not allocate a new
 *  array per read (it would defeat the fold memo's identity check). */
const EMPTY_MESSAGES: readonly ChatMessage[] = Object.freeze([]);

// ── Types ──────────────────────────────────────────────────────────────────

/**
 * Adapter event types — the v2 subscribe contract.  Mirrors the
 * `AdapterEvent` shape in ADR-050 §4.1.
 */
export type AdapterEvent =
  | { type: "liveUpdate"; reason: "streamDelta" | "recordComplete" | "userSent" | "flush" }
  | { type: "pageLoaded"; direction: "prev" | "next"; offset: number; limit: number; total: number }
  | { type: "flushAvailable"; pendingCount: number }
  | { type: "scrollToIndex"; index: number };

/**
 * UI command surface for the v2 adapter.  See ADR-050 §4.1.
 *
 * Note: named `ChatListAdapterV2` (NOT `ChatListAdapter`) because
 * v1 (`useChatListAdapter.ts`) exports an interface of the same name.
 * C5 will resolve the collision by removing v1 and renaming v2.
 */
export interface ChatListAdapterV2 {
  // ── Data output ──
  readonly blocks: readonly MessageBlock[];
  readonly totalBlocks: number;
  readonly messageOffset: number;
  readonly messageLimit: number;
  readonly messageTotal: number;
  /**
   * The turns this client knows about — the rail's only source of turn
   * identity and count (`GET /turns`).
   *
   * Not derivable from `blocks`: that window is a slice of the history, so a
   * turn the window boundary cuts through would be counted as a turn of its
   * own and the total would follow the scroll position. Empty is a legitimate
   * state (bound session, nothing probed yet).
   */
  readonly turnLedger: TurnLedger;
  /**
   * Monotonically increasing counter bumped whenever the cache is
   * REPLACED (jump operations: scrollToTop / scrollToBottom /
   * loadPageForMessage).  The controller's prepend-anchoring effect
   * watches this to distinguish genuine prepends (loadPrevPage) from
   * full-cache replacements — anchoring must be skipped on replace.
   */
  readonly cacheGeneration: number;
  /**
   * The id of the newest row the HUMAN wrote (the last `user`-type entry of the
   * loaded window), or `null` when the window holds none.
   *
   * This is the edge a surface triggers on for "an exchange just opened": one
   * value per exchange, changing once — when the optimistic send row is written,
   * before the HTTP round trip. It is a fact about the rows, not about the fold,
   * and it does not move when the assistant replies; a turn rail that re-probes
   * on a render output (a block type at the tail) instead re-probes every time
   * the fold is republished for an unrelated reason.
   */
  readonly newestUserRowId: string | null;

  // ── State queries ──
  readonly isAtTail: () => boolean;
  readonly hasPendingFlush: () => boolean;
  readonly hasOlder: boolean;
  readonly hasNewer: boolean;
  readonly isLoading: boolean;

  // ── Pagination primitives ──
  loadPrevPage(): Promise<void>;
  loadNextPage(): Promise<void>;
  /**
   * Load the initial page for a session that has no cached data.
   * Always loads the NEWEST page (tail).  Delegates to the chatStore's
   * ensureLatestInCache.
   */
  loadInitialPage(): Promise<void>;
  /**
   * Load the page containing the given absolute message index.
   * Used by session-switch restoration to ensure the content at the
   * user's saved position is in the rendering window before the
   * controller calls scrollToPosition.
   */
  loadPageForMessage(messageIndex: number): Promise<void>;
  /**
   * Load the page that should contain the given blockId, using
   * hintMessageIndex (the absolute message index of the first visible
   * block at save time) to compute the correct page.  If the blockId
   * is not in the hinted page, tries one page forward (compaction may
   * have shifted messages).  Used by session-switch restoration to
   * reload the user's browsing position.  After this resolves, the
   * controller calls vml.scrollToBlockId(blockId) and falls back to
   * scrollToBottom if the block is not found.
   */
  loadPageForBlockId(blockId: string, hintMessageIndex: number): Promise<void>;
  /**
   * Learn the session's turn count (`GET /turns?limit=0`, no rows). Called once
   * per session-open so the rail can draw an index of the whole session.
   */
  ensureTurnTotals(): Promise<void>;
  /**
   * Make the ledger know turns `[from, to]` — their spans AND their preview
   * text — in one request for the contiguous part it is missing.
   *
   * The rail draws a window of marks and hovers any of them, so the window is
   * exactly what has to be known. Idempotent and single-flight: a window that is
   * already known costs no request, and two slides in a row share the one in
   * flight rather than racing.
   */
  ensureTurnWindow(from: number, to: number): Promise<void>;
  /**
   * Reposition the transcript onto a turn and return its key (the block to
   * scroll to), or `null` when there is nothing there.
   */
  loadTurnWindow(turnIndex: number): Promise<string | null>;

  // ── Scroll primitives ──
  scrollToTop(): Promise<void>;
  scrollToBottom(): Promise<void>;
  scrollToPosition(blockIndex: number): Promise<void>;

  // ── Event subscription ──
  subscribe(cb: (event: AdapterEvent) => void): () => void;
}

// ── Per-session singleton store ────────────────────────────────────────────

/**
 * The TRANSCRIPT slice — everything a surface renders from the row window.
 *
 * One slice per kind of change, not one snapshot for the session. The store used
 * to rebuild a single `AdapterSnapshot` on every upstream notification, so a
 * write that touched only the turn ledger (a `/turns` probe) still produced a
 * new `blocks` array — i.e. re-folded the whole transcript and re-rendered every
 * mounted row — and every consumer that listed the facade in a dependency array
 * re-ran its effects. Slices are compared field by field, so a slice that did
 * not change keeps its identity and nothing downstream sees the tick.
 */
export interface ChatTranscriptSlice {
  readonly blocks: readonly MessageBlock[];
  readonly totalBlocks: number;
  readonly messageOffset: number;
  readonly messageLimit: number;
  readonly messageTotal: number;
  readonly isLoading: boolean;
  readonly hasOlder: boolean;
  readonly hasNewer: boolean;
  readonly atTail: boolean;
  readonly pendingCount: number;
  readonly hasPendingFlush: boolean;
  /**
   * Id of the newest HUMAN row in the window — `null` when the window holds
   * none.
   *
   * This is the edge a surface triggers on when it needs to react to "an
   * exchange just opened" (the turn rail re-probing its total, ADR-131 §rail).
   * It belongs on the data side because the fact does: the send path appends the
   * human's row, and the id changes exactly once per exchange. Deriving the same
   * event from the FOLD instead (`tailBlock.type === "user"`) put a store write
   * behind a rendered projection, which is a cycle with no damping — see
   * `ChatPanel`'s rail probe.
   */
  readonly newestUserRowId: string | null;
  /**
   * How many times the row window has been REPLACED (a jump: scrollToTop /
   * scrollToBottom / loadPageForBlockId / loadTurnWindow), as opposed to
   * extended by a prepend. The controller reads it to skip prepend anchoring on
   * a replacement.
   *
   * It lives in this slice, not beside it, because it is a fact about the rows:
   * a replacement that happens to fold to the same blocks must still reach the
   * controller, and the slice is the only channel that guarantees a
   * notification for anything a consumer of the window can observe.
   */
  readonly cacheGeneration: number;
}

/** The RAIL slice — what this client knows about the session's turn sequence. */
export interface ChatRailSlice {
  readonly turnLedger: TurnLedger;
}

/** The aggregate view: the two slices plus nothing else. Derived on read and
 *  cached, so it keeps its identity between real changes. */
interface AdapterSnapshot extends ChatTranscriptSlice {
  readonly turnLedger: TurnLedger;
}

/** The method half of the adapter — stable for the lifetime of a session. */
export type ChatListActions = Omit<
  ChatListAdapterV2,
  | "blocks"
  | "totalBlocks"
  | "messageOffset"
  | "messageLimit"
  | "messageTotal"
  | "isLoading"
  | "turnLedger"
  | "cacheGeneration"
  | "hasOlder"
  | "hasNewer"
  | "newestUserRowId"
  | "cacheGeneration"
>;

/** Per-session store instance — kept in a module-level Map so two
 *  components with the same (agentId, sessionId) share the same store. */
const stores = new Map<string, AdapterStore>();

/** Global listener fan-out — when ANY per-session store republishes a slice,
 *  every per-session store's local subscribers fire (each store filters by its
 *  own session key). */
type LocalListener = () => void;

/**
 * The store held outside React.  The adapter subscribes to BOTH `useChatStore`
 * (history / pagination cursor) and `chatAdapterStore` (liveBuffer); either kind
 * of update republishes only the slice it touched.
 */
class AdapterStore {
  readonly agentId: string;
  readonly sessionId: string;
  /** The current transcript slice — identity-stable until a transcript-relevant
   *  fact changes. */
  private transcript: ChatTranscriptSlice;
  /** The current rail slice — identity-stable until the ledger itself changes. */
  private rail: ChatRailSlice;
  /** `getSnapshot()`'s composition cache (see the method). */
  private aggregate: {
    transcript: ChatTranscriptSlice;
    rail: ChatRailSlice;
    built: AdapterSnapshot;
  } | null = null;
  /**
   * The last live projection published — the memo that makes {@link projectLive}
   * identity-preserving. Deliberately NOT part of any published slice: it is a
   * derivation cache, and republishing on a cache change would be the bug again.
   */
  private liveProjection: readonly ChatMessage[] = EMPTY_MESSAGES;
  /** `foldMessages` memo: the fold is rebuilt only for a new row array or a new
   *  live-preview array — never for a cursor, a ledger or a flag. */
  private foldMemo: {
    messages: readonly ChatMessage[];
    live: readonly ChatMessage[];
    blocks: readonly MessageBlock[];
  } | null = null;
  private listeners = new Set<LocalListener>();
  /** Event subscribers (for the `subscribe(cb)` API on ChatListAdapter). */
  private eventListeners = new Set<(event: AdapterEvent) => void>();

  /** Per-session deliverables derivation memo: keeps unchanged banners' object
   *  identity across the snapshot recomputes that every stream delta triggers.
   *  Lives and dies with this adapter (one per session). */
  private deliverablesMemo = new DeliverablesMemo();

  /** Unsubscribers for the two upstream store subscriptions. */
  private unsubHistory: (() => void) | null = null;
  private unsubAdapter: (() => void) | null = null;

  /** In-flight jump-to-bottom, shared with duplicate callers (see
   *  scrollToBottom). */
  private bottomJump: Promise<void> | null = null;

  /** The stable action surface. Created once per store, so a consumer may put
   *  it in a dependency array and depend on "the session", not on a tick. */
  readonly actions: ChatListActions;

  constructor(agentId: string, sessionId: string) {
    this.agentId = agentId;
    this.sessionId = sessionId;
    this.transcript = this.buildTranscriptSlice(null);
    this.rail = { turnLedger: this.readUpstreamLedger() };
    this.actions = {
      isAtTail: this.isAtTail,
      hasPendingFlush: this.hasPendingFlush,
      loadPrevPage: this.loadPrevPage,
      loadNextPage: this.loadNextPage,
      loadInitialPage: this.loadInitialPage,
      loadPageForMessage: this.loadPageForMessage,
      loadPageForBlockId: this.loadPageForBlockId,
      ensureTurnTotals: this.ensureTurnTotals,
      ensureTurnWindow: this.ensureTurnWindow,
      loadTurnWindow: this.loadTurnWindow,
      scrollToTop: this.scrollToTop,
      scrollToBottom: this.scrollToBottom,
      scrollToPosition: this.scrollToPosition,
      subscribe: this.subscribe,
    };
    this.bindUpstream();
  }

  /** Tear down — used when the LAST React subscriber disconnects. */
  teardown(): void {
    this.unsubHistory?.();
    this.unsubAdapter?.();
    this.unsubHistory = null;
    this.unsubAdapter = null;
    this.listeners.clear();
    this.eventListeners.clear();
  }

  // ── useSyncExternalStore hooks ──

  getTranscript = (): ChatTranscriptSlice => this.transcript;
  getRail = (): ChatRailSlice => this.rail;

  /** The aggregate view, cached against the two slices it is built from. */
  getSnapshot = (): AdapterSnapshot => {
    const cached = this.aggregate;
    if (cached && cached.transcript === this.transcript && cached.rail === this.rail) {
      return cached.built;
    }
    const built: AdapterSnapshot = {
      ...this.transcript,
      turnLedger: this.rail.turnLedger,
    };
    this.aggregate = { transcript: this.transcript, rail: this.rail, built };
    return built;
  };

  subscribeLocal = (cb: LocalListener): (() => void) => {
    this.listeners.add(cb);
    return () => { this.listeners.delete(cb); };
  };

  /** Public event subscription — used by both the React hook facade
   *  AND by the controller (C4).  Returns the unsubscribe function. */
  subscribe = (cb: (event: AdapterEvent) => void): (() => void) => {
    this.eventListeners.add(cb);
    return () => { this.eventListeners.delete(cb); };
  };

  // ── ChatListAdapter public methods ──

  loadPrevPage = async (): Promise<void> => {
    const snap = this.transcript;
    if (this.isLoading()) return;
    if (!snap.hasOlder) return;
    const nextOffset = Math.max(0, snap.messageOffset - PAGINATION_PAGE_SIZE);
    await useChatStore
      .getState()
      .loadSessionMessages(this.agentId, this.sessionId, nextOffset, PAGINATION_PAGE_SIZE);
  };

  loadNextPage = async (): Promise<void> => {
    const snap = this.transcript;
    if (this.isLoading()) return;
    if (!snap.hasNewer) return;
    const nextOffset = snap.messageOffset + snap.messageLimit;
    await useChatStore
      .getState()
      .loadSessionMessages(this.agentId, this.sessionId, nextOffset, PAGINATION_PAGE_SIZE);
  };

  loadInitialPage = async (): Promise<void> => {
    const ss = useChatStore.getState();
    await ss.ensureLatestInCache(this.agentId, this.sessionId);
  };

  loadPageForMessage = async (messageIndex: number): Promise<void> => {
    const ss = useChatStore.getState();
    const offset = Math.max(0, Math.floor(messageIndex / PAGINATION_PAGE_SIZE) * PAGINATION_PAGE_SIZE);
    await ss.loadSessionMessages(this.agentId, this.sessionId, offset, PAGINATION_PAGE_SIZE, true);
    this.markCacheReplaced();
  };

  loadPageForBlockId = async (blockId: string, hintMessageIndex: number): Promise<void> => {
    const ss = useChatStore.getState();
    const pageOffset = Math.max(0, Math.floor(hintMessageIndex / PAGINATION_PAGE_SIZE) * PAGINATION_PAGE_SIZE);

    // 1. Load the hinted page (replaceCache for a clean window).
    await ss.loadSessionMessages(this.agentId, this.sessionId, pageOffset, PAGINATION_PAGE_SIZE, true);
    this.markCacheReplaced();

    // 2. Check if the blockId is in the loaded blocks.
    if (this.transcript.blocks.some((b) => b.blockId === blockId)) return;

    // 3. Not found - try one page forward.  Compaction may have replaced
    //    older messages with a summary, shifting the target message to a
    //    later page.  More than one page of shift is extremely unlikely.
    const cur = ss.agentStates[this.agentId]?.sessionStates[this.sessionId];
    const total = cur?.messageTotal ?? 0;
    const nextOffset = pageOffset + PAGINATION_PAGE_SIZE;
    if (nextOffset < total) {
      await ss.loadSessionMessages(this.agentId, this.sessionId, nextOffset, PAGINATION_PAGE_SIZE, true);
      this.markCacheReplaced();
    }
    // If still not found, leave the last loaded page.  The controller's
    // init-scroll will try scrollToBlockId and fall back to scrollToBottom.
  };

  ensureTurnTotals = async (): Promise<void> => {
    const ss = useChatStore.getState();
    await ss.probeTurnTotal(this.agentId, this.sessionId);
  };

  /**
   * Spans + previews only: no rows arrive, so nothing in the rendered window
   * changes and the controller's `cacheGeneration` must NOT move — this is a
   * read-ahead for the rail, not a repositioning of the transcript.
   */
  ensureTurnWindow = async (from: number, to: number): Promise<void> => {
    const ss = useChatStore.getState();
    await ss.ensureTurnWindow(this.agentId, this.sessionId, from, to);
  };

  /**
   * A turn jump REPLACES the window, so the controller must treat it like the
   * other jump operations (`cacheGeneration`) and not like a prepend: there is
   * no shared prefix to anchor against.
   */
  loadTurnWindow = async (turnIndex: number): Promise<string | null> => {
    const ss = useChatStore.getState();
    const key = await ss.loadTurnWindow(this.agentId, this.sessionId, turnIndex);
    if (key === null) return null;
    this.markCacheReplaced();
    return key;
  };

  /**
   * Scroll to the OLDEST block.  If the head page (offset=0) is
   * already cached, just signal the controller.  Otherwise REPLACE
   * the cache with the head page in a single request — no intermediate
   * pages are loaded.
   */
  scrollToTop = async (): Promise<void> => {
    const ss = useChatStore.getState();
    const cur = ss.agentStates[this.agentId]?.sessionStates[this.sessionId];
    if (!cur) return;
    // Already at head?
    if (cur.messageOffset === 0 && cur.messages.length > 0) {
      this.refresh();
      return;
    }
    // Single jump: replace cache with offset=0 page.
    await ss.loadSessionMessages(this.agentId, this.sessionId, 0, PAGINATION_PAGE_SIZE, true);
    this.markCacheReplaced();
  };

  /**
   * Scroll to the NEWEST block (including liveBuffer).  If the tail
   * page is already cached, just signal the controller.  Otherwise
   * REPLACE the cache with the tail page in a single request.
   */
  scrollToBottom = (): Promise<void> => {
    // Coalesce concurrent jumps.  The arrow click and the controller's
    // followMode-convergence effect both call jumpToBottom about one frame
    // apart, and loadSessionMessages aborts the previous in-flight request
    // (and bumps `loadSequence`) BEFORE any guard — so a second call used to
    // throw away the page the first one was fetching, leaving the pane pinned
    // to the bottom of a mid-history window.  Duplicates now await the same
    // jump instead of starting a competing load.
    if (!this.bottomJump) {
      this.bottomJump = this.runScrollToBottom().finally(() => {
        this.bottomJump = null;
      });
    }
    return this.bottomJump;
  };

  private runScrollToBottom = async (): Promise<void> => {
    const ss = useChatStore.getState();
    const cur = ss.agentStates[this.agentId]?.sessionStates[this.sessionId];
    if (!cur) return;
    // Already at tail?  NOTE: this intentionally uses `limit > 0`
    // (NOT `isAtTail()`) because `limit === 0` means "no page loaded" -
    // scrollToBottom must still trigger an HTTP load in that case.
    //
    // No bumpVersion on this branch: the cursor didn't move, no
    // chatStore write happened, and the liveBuffer is already driven
    // by subscribeChatAdapter.  A gratuitous version bump here used to
    // feed the "effect → setState → effect" loop driven by the
    // contradiction-resolver effect in useScrollController (followMode
    // + needsLatestContent holding true across many spurious
    // re-renders — e.g. on resume-from-sleep).
    if (cur.messageLimit > 0 && cur.messageOffset + cur.messageLimit >= cur.messageTotal) {
      return;
    }
    // Single jump: replace cache with the tail page.
    const tailOffset = Math.max(0, cur.messageTotal - PAGINATION_PAGE_SIZE);
    await ss.loadSessionMessages(this.agentId, this.sessionId, tailOffset, PAGINATION_PAGE_SIZE, true);
    // A bare tail page can fold to a LONE explore block (see the helper) —
    // same treatment as the session-open/switch-back path.
    await expandWindowToTurnBoundary(this.agentId, this.sessionId);
    this.markCacheReplaced();
  };

  /**
   * Scroll to a specific block index (0 = first / oldest,
   * blocks.length-1 = last / newest).
   *
   * ADR-050 §4.1: if the target block is in the current window,
   * signal the controller to scrollToIndex.  If it's in an unloaded
   * page, walk pages until the target is in range, then signal.
   *
   * The actual vmlRef.scrollToIndex call is owned by the controller
   * (C4); the adapter records the pending target on the snapshot so
   * VML picks it up on its next render.
   */
  scrollToPosition = async (blockIndex: number): Promise<void> => {
    const snap = this.transcript;
    const clamped = Math.max(0, Math.min(blockIndex, snap.blocks.length - 1));
    // Record the pending scroll target.
    this.pendingScrollIndex = clamped;
    this.refresh();
    // Emit the scroll command — the controller (C4) subscribes and
    // executes vmlRef.scrollToIndex(index).
    this.emitEvent({ type: "scrollToIndex", index: clamped });
  };

  /** Pending scroll target index (read by VML on render). */
  pendingScrollIndex: number | null = null;

  /** Bumped on every cache-replacing jump (scrollToTop/Bottom/loadPageForMessage). */
  cacheGeneration = 0;

  isAtTail = (): boolean => this.transcript.atTail;
  hasPendingFlush = (): boolean => this.transcript.hasPendingFlush;
  isLoading = (): boolean => this.transcript.isLoading;

  private readUpstreamLedger(): TurnLedger {
    const ss = useChatStore.getState();
    return (
      ss.agentStates[this.agentId]?.sessionStates[this.sessionId]?.turnLedger ??
      EMPTY_LEDGER
    );
  }

  // ── Slice construction ──

  /**
   * Build the transcript slice.
   *
   * `prev` is the slice currently published (or `null` at construction): every
   * field that did not change is taken from it, and the returned object is
   * `null` when NOTHING changed — the caller then keeps the old identity and
   * publishes nothing. That "no change, no new object" rule is what keeps a
   * store tick that another slice caused from reaching the transcript at all.
   */
  private buildTranscriptSlice(prev: ChatTranscriptSlice | null): ChatTranscriptSlice;
  private buildTranscriptSlice(prev: ChatTranscriptSlice | null): ChatTranscriptSlice | null;
  private buildTranscriptSlice(prev: ChatTranscriptSlice | null): ChatTranscriptSlice | null {
    const ss = useChatStore.getState();
    const agent = ss.agentStates[this.agentId];
    const cur = agent?.sessionStates[this.sessionId];
    const historyMessages: readonly ChatMessage[] = cur?.messages ?? EMPTY_MESSAGES;
    const offset = cur?.messageOffset ?? 0;
    const limit = cur?.messageLimit ?? 0;
    const total = cur?.messageTotal ?? 0;
    const isLoading = cur?.isLoadingMore ?? false;
    const cacheGeneration = this.cacheGeneration;

    // atTail: window covers [total-limit, total).  ADR-050 post-C5 fix:
    // `limit === 0` (fresh session, no messages loaded yet) is also
    // considered at-tail so the liveBuffer streams fold into blocks
    // immediately - the user must see their optimistic message and any
    // streaming preview even before the initial HTTP load completes.
    //
    // Shared with chatStore's record_complete handler via
    // `isAtTail()` to prevent definition drift.
    const atTail = isAtTail(offset, limit, total);

    // liveBuffer projection - only streaming previews (thinkingStream /
    // assistantStream).  ADR-050 post-C5 fix: pendingUserMessage and
    // pendingRecordComplete are removed; completed records are written
    // directly into messages[] by chatStore.
    const dedupedLive = this.projectLive(
      atTail,
      getLiveBuffer(this.agentId, this.sessionId),
      historyMessages,
    );
    const pendingCount = dedupedLive.length;
    const hasPendingFlush = pendingCount > 0;

    const blocks = this.fold(historyMessages, dedupedLive);

    // The newest human row, by log order (the array is timestamp-sorted). The
    // optimistic send row is one of these: `chatStore.sendMessage` writes it
    // synchronously, before the HTTP round trip.
    let newestUserRowId: string | null = null;
    for (let i = historyMessages.length - 1; i >= 0; i--) {
      const m = historyMessages[i];
      if (m?.type === "user") {
        newestUserRowId = m.id;
        break;
      }
    }

    const hasOlder = offset > 0;
    const hasNewer = offset + limit < total;
    if (
      prev &&
      prev.blocks === blocks &&
      prev.messageOffset === offset &&
      prev.messageLimit === limit &&
      prev.messageTotal === total &&
      prev.isLoading === isLoading &&
      prev.hasOlder === hasOlder &&
      prev.hasNewer === hasNewer &&
      prev.atTail === atTail &&
      prev.pendingCount === pendingCount &&
      prev.hasPendingFlush === hasPendingFlush &&
      prev.newestUserRowId === newestUserRowId &&
      prev.cacheGeneration === cacheGeneration
    ) {
      return prev;
    }
    return {
      blocks,
      totalBlocks: blocks.length,
      messageOffset: offset,
      messageLimit: limit,
      messageTotal: total,
      isLoading,
      hasOlder,
      hasNewer,
      atTail,
      pendingCount,
      hasPendingFlush,
      newestUserRowId,
      cacheGeneration,
    };
  }

  /**
   * The live tail of the transcript, as a value with a STABLE identity.
   *
   * Upstream hands us a live buffer object; the projection onto "entries not yet
   * in history" is a derivation, and a freshly allocated array would defeat the
   * fold memo below (identity equality) on every notification — which is exactly
   * how a `/turns` probe or a flag write used to cost a full re-fold and a
   * re-render of every mounted row. So the derivation compares itself against
   * the previous projection (at most two entries, element-wise by identity) and
   * returns that same array when nothing was actually added or removed.
   *
   * Dedup is by id, history wins: a stream that has just been committed to
   * `messages` must not also appear as a live row.
   */
  private projectLive(
    atTail: boolean,
    lb: LiveBuffer,
    historyMessages: readonly ChatMessage[],
  ): readonly ChatMessage[] {
    const prev = this.liveProjection;
    if (!atTail || (!lb.thinkingStream && !lb.assistantStream)) {
      if (prev === EMPTY_MESSAGES) return prev;
      this.liveProjection = EMPTY_MESSAGES;
      return EMPTY_MESSAGES;
    }
    const historyIds = new Set(historyMessages.map((m) => m.id));
    const wanted: ChatMessage[] = [];
    for (const m of [lb.thinkingStream, lb.assistantStream]) {
      if (m && !historyIds.has(m.id)) wanted.push(m);
    }
    if (wanted.length === 0) {
      if (prev === EMPTY_MESSAGES) return prev;
      this.liveProjection = EMPTY_MESSAGES;
      return EMPTY_MESSAGES;
    }
    if (prev.length === wanted.length && prev.every((m, i) => m === wanted[i])) return prev;
    this.liveProjection = wanted;
    return wanted;
  }

  /**
   * Fold the row window, memoized on the two inputs the fold actually depends
   * on. A cursor change, a flag or a turn-ledger write must not re-fold 200+
   * rows (the fold runs a pre-pass plus a main pass and allocates a block per
   * run), and it must not hand the render layer a new `blocks` array — every
   * memoized row compares by identity.
   */
  private fold(
    historyMessages: readonly ChatMessage[],
    dedupedLive: readonly ChatMessage[],
  ): readonly MessageBlock[] {
    const memo = this.foldMemo;
    if (memo && memo.messages === historyMessages && memo.live === dedupedLive) {
      return memo.blocks;
    }
    let blocks: readonly MessageBlock[];
    if (dedupedLive.length === 0) {
      blocks = foldMessages(this.deliverablesMemo.resolve(historyMessages as ChatMessage[]));
    } else {
      const merged = [...historyMessages, ...dedupedLive].sort(
        (a, b) => a.timestamp - b.timestamp,
      );
      const folded = foldMessages(this.deliverablesMemo.resolve(merged));
      // Mark isLive: any block whose items include at least one liveBuffer id.
      const liveIds = new Set(dedupedLive.map((m) => m.id));
      blocks = folded.map((b) => {
        const isLive = b.items.some((it) => liveIds.has(it.id));
        return isLive ? { ...b, isLive: true } : b;
      });
    }
    this.foldMemo = { messages: historyMessages, live: dedupedLive, blocks };
    return blocks;
  }

  /**
   * The row window was REPLACED, not extended — bump the counter the controller
   * watches, and go through `refresh()` so the bump reaches subscribers even
   * when the replacement folds to the very same blocks.
   *
   * The single-snapshot version bumped the counter and left notification to
   * whatever else happened to write; a replacement whose blocks were identical
   * therefore reached nobody.
   */
  private markCacheReplaced(): void {
    this.cacheGeneration += 1;
    this.refresh();
  }

  /**
   * Re-read upstream and republish ONLY the slices that changed.
   *
   * The single-snapshot version this replaces rebuilt `blocks` (a full fold)
   * and every flag on any notification, including the ones a `/turns` probe or
   * a cursor bookkeeping write produces — so "the rail learned one turn" cost a
   * transcript re-fold and a re-render of every mounted row.
   */
  private refresh(): void {
    const transcript = this.buildTranscriptSlice(this.transcript);
    const ledger = this.readUpstreamLedger();
    const rail = ledger === this.rail.turnLedger ? this.rail : { turnLedger: ledger };
    if (transcript === this.transcript && rail === this.rail) return;
    this.transcript = transcript;
    this.rail = rail;
    this.notifyListeners();
  }

  private notifyListeners(): void {
    for (const cb of this.listeners) cb();
  }

  private emitEvent(event: AdapterEvent): void {
    for (const cb of this.eventListeners) {
      try {
        cb(event);
      } catch (err) {
        // eslint-disable-next-line no-console
        console.error("[chatListAdapter] event subscriber threw:", err);
      }
    }
  }

  private bindUpstream(): void {
    // Subscribe to chatStore (history).  Re-derive on any change.
    this.unsubHistory = useChatStore.subscribe((s, prev) => {
      const a = s.agentStates[this.agentId]?.sessionStates[this.sessionId];
      const p = prev.agentStates[this.agentId]?.sessionStates[this.sessionId];
      if (a === p) return;
      // Capture total for the pageLoaded event meta.
      const totalChanged = a?.messageTotal !== p?.messageTotal;
      const prevOffset = p?.messageOffset ?? 0;
      const prevLimit = p?.messageLimit ?? 0;
      const prevTotal = p?.messageTotal ?? 0;
      this.refresh();
      // Emit a pageLoaded event if the cursor changed.
      if (a && (a.messageOffset !== prevOffset
        || a.messageLimit !== prevLimit
        || a.messageTotal !== prevTotal)) {
        const direction: "prev" | "next" = totalChanged && a.messageTotal > prevTotal
          ? "next"
          : a.messageOffset < prevOffset
            ? "prev"
            : "next";
        this.emitEvent({
          type: "pageLoaded",
          direction,
          offset: a.messageOffset,
          limit: a.messageLimit,
          total: a.messageTotal,
        });
      }
    });

    // Subscribe to chatAdapterStore (liveBuffer / flags).  We piggyback
    // on the existing `subscribeChatAdapter` (event-style) which is
    // already wired up in C2; the v2 adapter translates the
    // `liveUpdate / recordComplete / flushAvailable / pageLoaded`
    // events into ChatListAdapter events.
    this.unsubAdapter = subscribeChatAdapter((event: ChatAdapterEvent) => {
      if (event.sessionKey !== sessionKey(this.agentId, this.sessionId)) return;
      switch (event.kind) {
        case "liveUpdate":
          this.refresh();
          this.emitEvent({ type: "liveUpdate", reason: "streamDelta" });
          break;
        case "recordComplete":
          this.refresh();
          this.emitEvent({ type: "liveUpdate", reason: "recordComplete" });
          break;
        case "flushAvailable":
          this.refresh();
          this.emitEvent({ type: "flushAvailable", pendingCount: this.transcript.pendingCount });
          break;
        case "pageLoaded":
          // Already handled by the chatStore subscription above.
          break;
      }
    });
  }
}

function sessionKey(agentId: string, sessionId: string): string {
  return `${agentId}:${sessionId}`;
}

/**
 * Get (or create) the per-(agentId, sessionId) adapter store singleton.
 * Releases the singleton when the React component that called this hook
 * unmounts — so a long-lived app doesn't accumulate dead stores.
 */
function getOrCreateStore(agentId: string, sessionId: string): AdapterStore {
  const key = sessionKey(agentId, sessionId);
  let store = stores.get(key);
  if (store) return store;
  store = new AdapterStore(agentId, sessionId);
  stores.set(key, store);
  return store;
}

// ── Noop store (for null agent/session) ─────────────────────────────────────
// Frozen noop slices + stable subscribe/getSnapshot functions so that
// useSyncExternalStore can be called UNCONDITIONALLY in a hook body,
// satisfying the Rules of Hooks even when agentId/sessionId are null.

const NOOP_TRANSCRIPT: ChatTranscriptSlice = Object.freeze({
  blocks: EMPTY_BLOCKS,
  totalBlocks: 0,
  messageOffset: 0,
  messageLimit: 0,
  messageTotal: 0,
  isLoading: false,
  hasOlder: false,
  hasNewer: false,
  atTail: false,
  pendingCount: 0,
  hasPendingFlush: false,
  newestUserRowId: null,
  cacheGeneration: 0,
});

const NOOP_RAIL: ChatRailSlice = Object.freeze({ turnLedger: EMPTY_LEDGER });
const NOOP_AGGREGATE: AdapterSnapshot = Object.freeze({
  ...NOOP_TRANSCRIPT,
  turnLedger: EMPTY_LEDGER,
});

const noopSubscribe = (_cb: LocalListener): (() => void) => () => {};
const noopGetTranscript = (): ChatTranscriptSlice => NOOP_TRANSCRIPT;
const noopGetRail = (): ChatRailSlice => NOOP_RAIL;

const NOOP_ACTIONS: ChatListActions = Object.freeze({
  isAtTail: () => false,
  hasPendingFlush: () => false,
  loadPrevPage: async () => {},
  loadNextPage: async () => {},
  loadInitialPage: async () => {},
  loadPageForMessage: async () => {},
  loadPageForBlockId: async () => {},
  ensureTurnTotals: async () => {},
  ensureTurnWindow: async () => {},
  loadTurnWindow: async () => null,
  scrollToTop: async () => {},
  scrollToBottom: async () => {},
  scrollToPosition: async () => {},
  subscribe: () => () => {},
});

const NOOP_ADAPTER: ChatListAdapterV2 = Object.freeze({
  ...NOOP_AGGREGATE,
  ...NOOP_ACTIONS,
});

/** The per-session store for a (agent, session) pair, or null when unbound.
 *  Not a hook: a map lookup, so it may be called on any branch. */
function storeFor(
  agentId: string | null,
  sessionId: string | null,
): AdapterStore | null {
  return agentId && sessionId ? getOrCreateStore(agentId, sessionId) : null;
}

// ── React hooks ────────────────────────────────────────────────────────────

/**
 * The transcript slice — the ONE subscription a rows-only surface needs.
 *
 * Separate from the rail's, deliberately: a `/turns` probe, a cursor write or a
 * delivery flag used to republish the whole session (a fresh `blocks` array
 * included), so every mounted row and every effect keyed on the facade re-ran.
 * This slice keeps its identity through all of those, so a surface that only
 * draws rows re-renders only when rows changed.
 *
 * Internal: the facade below is what the app mounts, and composing the three
 * narrow subscriptions there is what keeps them from drifting apart. Exporting
 * them before a surface actually splits its rendering would be an abstraction
 * with no second user.
 *
 * `useSyncExternalStore` is called unconditionally (Rules of Hooks); an unbound
 * session subscribes to a frozen noop store.
 */
function useTranscriptSlice(
  store: AdapterStore | null,
): ChatTranscriptSlice {
  return useSyncExternalStore(
    store ? store.subscribeLocal : noopSubscribe,
    store ? store.getTranscript : noopGetTranscript,
    store ? store.getTranscript : noopGetTranscript,
  );
}

/** The rail slice — what this client knows about the session's turn sequence.
 *  Changes when the ledger changes and at no other time. */
function useRailSlice(store: AdapterStore | null): ChatRailSlice {
  return useSyncExternalStore(
    store ? store.subscribeLocal : noopSubscribe,
    store ? store.getRail : noopGetRail,
    store ? store.getRail : noopGetRail,
  );
}

/**
 * The action surface of one session: pagination, turn reads, scroll jumps,
 * events. Its identity is per SESSION, not per tick, so it is the right thing
 * for a dependency array — `[actions]` means "this session", never "something
 * in this session changed".
 *
 * A surface must not answer "did the data change?" through this object: that
 * question belongs to the data slices above. `[adapter]` in a dependency array
 * is what turned a render-time derivation into a store write loop.
 */
export function useChatListActions(
  agentId: string | null,
  sessionId: string | null,
): ChatListActions {
  const store = storeFor(agentId, sessionId);
  return store ? store.actions : NOOP_ACTIONS;
}

/**
 * The aggregate facade — data slices + actions in one object, for the surfaces
 * that need both and re-render on data anyway (the transcript, the scroll
 * controller, the rail).
 *
 * Assembled from the two slice subscriptions above, so "which changes cause a
 * render" has exactly one definition. The object is memoized on those slices
 * plus the store, which means it is stable while they are — but it still
 * changes when EITHER data slice does, which is why it must not appear in a
 * dependency array whose effect only calls methods. Use `useChatListActions`
 * for those.
 */
export function useChatListAdapter(
  agentId: string | null,
  sessionId: string | null,
): ChatListAdapterV2 {
  const store = storeFor(agentId, sessionId);
  const transcript = useTranscriptSlice(store);
  const rail = useRailSlice(store);
  return useMemo<ChatListAdapterV2>(() => {
    // `store` may be null when no session is bound: the frozen noop keeps
    // consumers callable. The check lives INSIDE the factory so `useMemo` is
    // called unconditionally (Rules of Hooks).
    if (!store) return NOOP_ADAPTER;
    return {
      ...transcript,
      ...store.actions,
      turnLedger: rail.turnLedger,
    };
  }, [store, transcript, rail]);
}

// Re-export the in-store event API for the controller (C4) to hook into
// without going through the React hook.
export function __adapterStoreFor(
  agentId: string,
  sessionId: string,
): AdapterStore | null {
  const key = sessionKey(agentId, sessionId);
  return stores.get(key) ?? null;
}

/** Drop a per-session adapter store and tear it down.  Used on session
 *  close / eviction so the singleton map doesn't leak. */
export function __releaseAdapterStore(agentId: string, sessionId: string): void {
  const key = sessionKey(agentId, sessionId);
  const store = stores.get(key);
  if (!store) return;
  store.teardown();
  stores.delete(key);
  releaseAdapterSession(agentId, sessionId);
}

/** Test-only helper: create a fresh per-session store WITHOUT going
 *  through React.  Used by `chatListAdapter.test.ts` to drive the
 *  snapshot builder directly.  Returns the new store. */
export function __createAdapterStoreForTest(
  agentId: string,
  sessionId: string,
): AdapterStore {
  const key = sessionKey(agentId, sessionId);
  // Tear down any previous store at this key.
  const existing = stores.get(key);
  if (existing) {
    existing.teardown();
    stores.delete(key);
  }
  const store = new AdapterStore(agentId, sessionId);
  stores.set(key, store);
  return store;
}
