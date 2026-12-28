import React, { useEffect, useInsertionEffect, useLayoutEffect, useRef, useState, useCallback, useMemo } from "react";
import { createPortal } from "react-dom";
import { Channel, invoke, convertFileSrc } from "@tauri-apps/api/core";
import { uploadPercent } from "./uploadProgress";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore, type ConnectionStatus } from "../../stores/chatStore";
import { useGatewayStore } from "../../stores/gatewayStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { useSkillStore } from "../../stores/skillStore";
import { useUserProfileStore } from "../../stores/userProfileStore";
import { useComposerSpill } from "./useComposerSpill";
import { useTranslation } from "../../i18n/useTranslation";
import type { ToolApprovalNeededEvent, AttachedItem } from "../../lib/types";
import { isProcessing, getProcessingPhase, type ProcessingPhase } from "../../lib/types";
import { agentActivity } from "../../lib/agentActivity";
import { contentBottomGap } from "../../lib/transcriptBottomSpace";
import { cn } from "../../lib/utils";
import { CHAT_INDENT_CSS } from "./blockLayout";
import { DIALOG_FRAME_CLASS } from "../../lib/dialogChrome";
import { reasoningLevelsFor } from "../../lib/reasoningEfforts";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { startAgentAndSyncUI } from "../../lib/agent-start";
import { isFileDropClaimed } from "../../lib/fileDropClaim";
import { blobToBase64, extensionForFile } from "./clipboardImageExt";
import { useChatComposerBridge } from "../../hooks/useChatComposerBridge";
import { COMPOSER_FIELD_ONE_LINE_PX, useAutoGrowTextarea } from "../../hooks/useAutoGrowTextarea";
import { useComposerAutofocus } from "../../hooks/useComposerAutofocus";
import { detectPaste } from "./pasteDetect";
import { startScreenshot } from "../../lib/screenshot";
import { COMPOSER_SHELL_CN, COMPOSER_WRAP_CN, composerChip, composerModelPill, composerModelPillDrawer, composerPlusButton, composerSendButton, listRowHover, menuItemHover, menuItemSelected, toolbarIconButton } from "../../lib/ui-styles";
import { AddProviderFlow } from "../harness/AddProviderFlow";
import * as sessionControl from "../../lib/session-control";
import { useActiveSessionReadOnly } from "../../lib/session-write-access";
import { useInitiatorIdentity } from "../../lib/sessionInitiator";
import type { SpeakerKind } from "./speakerBubble";
import { Bot, Play, Send, ChevronDown, ChevronRight, ChevronLeft, ChevronsDown, ChevronsUp, Wrench, AlertTriangle, X, Square, Plus, Layers, Loader, Image, Brain, Circle, CircleDot, Clipboard, Upload, Check, Clock, RefreshCw } from "lucide-react";
import type { ChatMessage, ModelEntry, ProviderAccount } from "../../lib/types";
import { ContextUsageIcon } from "./ContextUsageIcon";
import { SessionVisibilityMenuItem } from "./SessionVisibilityToggle";
import { blockIndexOfRawMessage } from "./messageFolder";
import { PlaceholderBar } from "./PlaceholderBar";
import { useSessionScope } from "./useSessionScope";
import { composerButtonState } from "./composerButton";
import { VirtualMessageList, type VirtualMessageListHandle } from "./VirtualMessageList";
import { TranscriptBottomSpace } from "./TranscriptBottomSpace";
import { TRANSCRIPT_VIEWPORT_ANCHOR_CLASS } from "./transcriptViewportClass";
import { RAIL_ROW_PITCH_PX, TurnRail, type TurnRailHandle } from "./TurnRail";
import { railSlideOffsetPx } from "./railWindow";

/**
 * How close to the bottom counts as "reading the newest content".
 *
 * A few pixels of slack absorb sub-pixel scroll positions and a virtualizer
 * whose total height is still settling; anything more would call a viewport one
 * row short of the end "at the bottom", which is the mistake this rule exists to
 * avoid making in the other direction.
 */
const RAIL_BOTTOM_SLACK_PX = 24;
import { previewOf, railMarks, turnPositionAtRow } from "./turnLedger";
import { absoluteMessageIndexAt, firstBlockIdOfTurn, fractionalRawRowAt } from "./blockMessageIndex";
import { OverlayScrollbar, OverlayScrollTarget } from "../common/OverlayScrollbar";
import { OVERLAY_SCROLL_HOST_CLASS, OVERLAY_SCROLL_VIEWPORT_CLASS } from "../common/overlayScrollThumb";
import { ScrollEdgeShadow, SCROLL_EDGE_SHADOW_THRESHOLD_PX } from "../common/ScrollEdgeShadow";
import { useLiveStream, getChatAdapterSession, releaseAdapterSession } from "./chatAdapterStore";
import { useChatListAdapter, useChatListActions } from "./chatListAdapter";
import { useTurnTotalProbe } from "./useTurnTotalProbe";
import { useScrollController } from "./useScrollController";
import { ContextMenu, useContextMenu } from "../common/ContextMenu";
import { ProviderLogo } from "../common/ProviderLogo";
import { ConfigureModelButton } from "./ConfigureModelButton";
import { ExternalInstallCard } from "./ExternalInstallCard";
import { ExternalLoginCard } from "./ExternalLoginCard";
import {
  dismissExternalLoginCard,
  ensureVendorCli,
  isExternalLoginCardDismissed,
  launchVendorCliLogin,
  loadExternalUiPolicy,
  policyFromAgentMeta,
  repairVendorCliPath,
  type ExternalUiPolicy,
} from "../../lib/externalUi";
import { fetchLocalNodeStatus } from "../../lib/local-node";
import { useToast } from "../common/ToastProvider";
import type { ExternalLoginHost } from "./ExternalLoginCard";

/**
 * Measure natural dimensions of an image whose src is already settable in the
 * DOM (data URL, asset protocol URL, blob URL). Returns the naturalWidth /
 * naturalHeight that the browser exposes once the image has loaded. ADR-046
 * uses these to populate `image_upload.width` / `.height` so the runtime
 * doesn't have to re-decode the blob just to render a thumbnail.
 */
function measureImage(src: string): Promise<{ width: number; height: number }> {
  return new Promise((resolve, reject) => {
    const img = new window.Image();
    img.onload = () =>
      resolve({ width: img.naturalWidth, height: img.naturalHeight });
    img.onerror = () => reject(new Error("Failed to load image for dimension detection"));
    img.src = src;
  });
}

/**
 * Merge an internal ref (used for click-outside detection) with an external
 * ref (used by the parent for layout measurement). Both refs are kept in sync
 * on every commit.
 */
function useMergedRef<T>(
    internalRef: React.RefObject<T | null>,
    externalRef?: React.Ref<T | null>,
): React.RefCallback<T | null> {
    return useCallback(
        (el: T | null) => {
            internalRef.current = el;
            if (typeof externalRef === "function") {
                externalRef(el);
            } else if (externalRef && typeof externalRef === "object") {
                (externalRef as React.MutableRefObject<T | null>).current = el;
            }
        },
        [internalRef, externalRef],
    );
}

import { AskQuestionCard } from "./AskQuestionCard";
import { DebugPausedBanner } from "./DebugPausedBanner";
import { RetryWaitBanner } from "./RetryWaitBanner";
import { SessionTabBar } from "./SessionTabBar";
import { DelegationCapsuleBar } from "./DelegationCapsuleBar";
import {
  ChildSessionView,
  useSubagentReadonlyActive,
} from "./ChildSessionView";
import { approvalMatchesSession } from "./ExploreBlock";
import { ComposerPlusMenu } from "./ComposerPlusMenu";
import { DocumentChip } from "./DocumentChip";
import { AttachmentChipRow } from "./AttachmentChipRow";
import { AttachedContextChips } from "./AttachedContextChips";
import { ToolbarDropdownTrigger } from "../common/ToolbarDropdown";
import { computeDropdownPlacement } from "../../lib/dropdownPosition";
import { Tooltip } from "../common/Tooltip";
import { log } from "../../lib/logger";
import {
    deriveProtocolBadge,
    showsResponsesMark,
    strippedFieldsText,
} from "../../lib/modelProtocol";

// CHAT_BOTTOM_THRESHOLD_PX removed - pinned-to-bottom detection is now
// owned by useScrollController's state machine (PIN_THRESHOLD_PX).

// Stable empty array reference for the `messages` Zustand selector.
// Returning `[]` literals from a selector creates a new reference on every
// `getSnapshot` call, which trips useSyncExternalStore's "The result of
// getSnapshot should be cached" check and produces a "Maximum update depth
// exceeded" infinite re-render loop during transient states (mount, agent
// switch, session switch) where the agent's session entry does not yet
// exist. The same pattern is already used in RightPanel.tsx.
const EMPTY_MESSAGES: ChatMessage[] = [];

// Shared shell used by every pre-session placeholder (no-agents / no-selection
// / agent-stopped / session-loading) AND by the live chat view itself.
// Keeping the shape, border, and bg identical eliminates a visible flash on
// agent switch or app cold-start: the placeholder occupies the same rounded
// panel slot as the chat view, so when the session finally hydrates there is
// no transparent gap to "fill in". Mirrors the file-editor suspense shell in
// AppLayout.tsx for the same reason.
const CHAT_PANEL_SHELL_CN = cn(CAPSULE_PANE_CN, "min-w-[338px] flex-1 bg-chat-body");

// Embedded variant (design 27 §6.1, WeChat model): AgentPage owns the
// capsule shell and the unified tab strip (pinned chat tab + exec tabs),
// ChatPanel contributes only the flex column inside — a second capsule /
// tab bar here would double the border.
const CHAT_PANEL_EMBEDDED_CN = "flex min-h-0 min-w-0 flex-1 flex-col bg-chat-body";

/**
 * Data-driven scroll snapshot.  Stored per session key when the user
 * navigates away, consumed by useScrollController on return.
 *
 *   - atBottom: true when the user was viewing the latest content
 *     (or the session was streaming).  On return, the controller
 *     calls scrollToBottom().
 *   - firstVisibleBlockId: content-derived blockId of the first
 *     visible block when the user left.  Used to restore the exact
 *     reading position via vml.scrollToBlockId().  Stable across
 *     session switches (survives VML remount, page reload, etc.).
 */
interface ChatScrollSnapshot {
  atBottom: boolean;
  firstVisibleBlockId: string | null;
  /** Adapter messageOffset at save time. Pagination cursor (data, not pixels). */
  messageOffset: number | null;
  /** ABSOLUTE message index of the first visible block at save time — the
   *  union of `messageOffset` and the block's position inside the window.
   *  Pagination reads message indexes, so this is the only value a restore may
   *  hand to `loadPageForBlockId`; adding a BLOCK index to `messageOffset`
   *  under-counts by however many messages the folds compressed, which loads
   *  an earlier page and strands the restore at the edge of it
   *  (./blockMessageIndex.ts has the arithmetic and the failure story). */
  firstVisibleMessageIndex: number | null;
  /** Pixels from that block's top to the viewport top — the part of the
   *  reading position a block id cannot express (a block may be a whole
   *  explore run, so aligning its top scrolls back to the head of the run). */
  blockOffset: number | null;
  /**
   * The TURN the reader was in — the unit the window is loaded by, so a restore
   * fetches exactly the turn it needs instead of guessing a page from a message
   * index (that guess is what landed restores "many records above" the reader).
   */
  turnIndex: number | null;
  /** That turn's content-derived key, used to VERIFY the index still names it:
   *  indices shift if the log was compacted, keys do not. */
  turnKey: string | null;
  /** The session's turn count at save time. When it still matches, the saved
   *  index needs no verification — nothing was inserted above it. */
  turnTotal: number | null;
}

// Bounded LRU: cap snapshot entries to MAX_SCROLL_SNAPSHOTS so a long-lived
// session that toggles Settings/Harness/Docs many times can't grow this Map
// without bound.  Each snapshot is ~50 bytes; 64 entries ≈ 3.2 KB, negligible.
// Eviction uses Map insertion order (JS Map preserves insertion order), so
// the OLDEST snapshot is dropped when the cap is exceeded — fine because
// the user just toggled away from the settings nav-back use case which is
// the only consumer of these snapshots.
// The activity line's dot per phase (ADR-049's visibility contract, unchanged:
// one line per processing phase). `idle` and `paused` are deliberately absent
// — nothing is running, and the pause banners own the paused state.
const PHASE_DOTS: Partial<Record<ProcessingPhase, string>> = {
  thinking: "bg-purple-500",
  waiting: "bg-loading",
  streaming: "bg-[var(--color-accent)]",
  tool_executing: "bg-info-solid",
  waiting_approval: "bg-warning-solid",
};

const MAX_SCROLL_SNAPSHOTS = 64;
const chatScrollSnapshots = new Map<string, ChatScrollSnapshot>();

function setScrollSnapshot(key: string, snapshot: ChatScrollSnapshot): void {
  chatScrollSnapshots.set(key, snapshot);
  if (chatScrollSnapshots.size > MAX_SCROLL_SNAPSHOTS) {
    const oldestKey = chatScrollSnapshots.keys().next().value;
    if (oldestKey !== undefined) chatScrollSnapshots.delete(oldestKey);
  }
}

/**
 * Monotonic counter for `pendingAttachedItems[].tempId`.
 *
 * Combined with `Date.now()` (see `nextAttachmentTempId`), this gives
 * unique keys even when multiple uploads fire within the same millisecond
 * — a pure `Date.now()` suffix collided when several files were uploaded
 * at once, producing React duplicate-key warnings. Module-scoped (not
 * React-state) because we want uniqueness across hot-reload boundaries
 * too, and the value is purely a transient key, never persisted.
 */
let pendingAttachmentSeq = 0;

/**
 * The single-file ceiling the runtime enforces, asked for instead of mirrored
 * (ADR-122 D6). The old `MAX_UPLOAD_BYTES = 50 MiB` copy in this file was the
 * transport cap, which is no longer what limits a file: the ceiling is now
 * deployment-configurable (`ACOWORK_MAX_UPLOAD_BYTES`, default 1 GiB), so any
 * constant here could only be wrong. Cached for the window's lifetime — a
 * restart is what changes it.
 *
 * Still purely a UX optimization: the size pre-check below gives instant
 * feedback where the runtime would answer 413 only after the bytes travelled.
 */
let uploadLimitBytesCache: number | undefined;

async function uploadLimitBytes(): Promise<number | undefined> {
  if (uploadLimitBytesCache === undefined) {
    try {
      uploadLimitBytesCache = await invoke<number>("get_upload_limit_bytes");
    } catch (err) {
      log.debug("[ChatPanel] get_upload_limit_bytes failed", err);
      return undefined; // unknown ceiling: let the runtime decide
    }
  }
  return uploadLimitBytesCache;
}

/** Human-readable size for toast messages (e.g. "47.3 MB"). */
function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

/**
 * Pick the input-box placeholder from (effectiveConnection, activeSkill).
 * P0 of unified-diagnostics plan §3.1.2.
 *
 * The MQTT verdict is the single authority for connection gating: the
 * old `gatewayStatus` branch was removed because the HTTP probe is a
 * display-side signal, and a superseded probe's late failure must never
 * decide what the user sees about the real connection (2026-09-22
 * incident: the input box stayed "正在重新连接..." after MQTT healed).
 *
 *   - connecting          → "正在连接 Agent..."
 *   - reconnecting        → "正在重新连接..."
 *   - stale               → "连接状态异常，正在恢复..."
 *   - disconnected / idle → "Gateway 未连接"
 *   - connected           → normal "输入消息..." / "输入参数..."
 *
 * Note: `stale` is a transient verdict (≤ STALE_GRACE_MS by definition),
 * so users normally see "正在连接 Agent..." / "正在重新连接..." and only
 * briefly "连接状态异常，正在恢复..." before the watchdog auto-recovers.
 * The stale placeholder exists so users aren't left wondering during the
 * recovery window.
 */
type InputPlaceholderKey =
  | "inputParams"
  | "inputMessage"
  | "inputParamsConnecting"
  | "inputMessageConnecting"
  | "inputParamsReconnecting"
  | "inputMessageReconnecting"
  | "inputParamsStale"
  | "inputMessageStale"
  | "inputParamsInterrupt"
  | "inputMessageInterrupt"
  | "inputGatewayDisconnected";

export function getInputPlaceholderKey(
  gatewayStatus: string,
  effective: ConnectionStatus,
  activeSkill: boolean,
  sending: boolean,
): InputPlaceholderKey {
  // Agent is busy — Enter sends the message now and interrupts the running
  // turn (one-step send). Say so up-front: the click is not a no-op and it is
  // not "wait your turn" either.
  if (sending) return activeSkill ? "inputParamsInterrupt" : "inputMessageInterrupt";
  // `idle` = no Rust MQTT client yet. With the Gateway answering that is
  // the boot race before the client is created (same rule as the title-bar
  // pill), not an outage — the normal placeholder is the honest one.
  if (effective === "idle" && gatewayStatus === "connected") {
    return activeSkill ? "inputParams" : "inputMessage";
  }
  if (gatewayStatus !== "connected") return "inputGatewayDisconnected";
  switch (effective) {
    case "connecting":
      return activeSkill ? "inputParamsConnecting" : "inputMessageConnecting";
    case "reconnecting":
      return activeSkill ? "inputParamsReconnecting" : "inputMessageReconnecting";
    case "stale":
      return activeSkill ? "inputParamsStale" : "inputMessageStale";
    case "disconnected":
    case "idle":
      return "inputGatewayDisconnected";
    case "connected":
    default:
      return activeSkill ? "inputParams" : "inputMessage";
  }
}

// Stable empty defaults so memoized transcript rows keep prop identity when
// the session has no pending approvals / questions (AGENTS.md store rule).
const EMPTY_APPROVALS: Record<string, ToolApprovalNeededEvent> = {};
const EMPTY_QUESTIONS: never[] = [];

export function ChatPanel({ embedded = false }: { embedded?: boolean }) {
  const shellCn = embedded ? CHAT_PANEL_EMBEDDED_CN : CHAT_PANEL_SHELL_CN;
  const { t } = useTranslation();
  const { addToast } = useToast();
  const { selectedAgentId } = useAgentStore();
  // An oversize paste becomes a workspace file and the send carries a reference
  // to it instead of the words (`useComposerSpill` owns the one-spill-at-a-time
  // gate, the same one the Chat composer uses).
  const notifySpill = useCallback(
    (message: string) => addToast({ type: "info", message }),
    [addToast],
  );
  const spillComposerText = useComposerSpill(selectedAgentId ?? "", notifySpill);
  const selectedAgent = useAgentStore((s) => selectedAgentId ? s.agents[selectedAgentId]?.meta : undefined);
  // Ponytail bug-fix (2026-09): button mash inside the 1-3s MQTT-online
  // window previously hit the Gateway "already running" branch and
  // surfaced a misleading error toast. The store's `startingAgentIds`
  // is the dedup gate; reading it reactively keeps the Play button in
  // a disabled spinner state until the start round-trip settles.
  const isStarting = useAgentStore((s) =>
    selectedAgentId ? s.startingAgentIds.has(selectedAgentId) : false,
  );

  // ── Chat-top scroll shadow ─────────────────────────────────────
  // Drives `ScrollEdgeShadow` right under the session tab bar (see
  // components/common/ScrollEdgeShadow.tsx for the shared look and the shared
  // dead zone). Updated in the messages container's onScroll; setting the same
  // boolean value is a no-op re-render, so updating it on every scroll event
  // is cheap.
  const [chatScrolledFromTop, setChatScrolledFromTop] = useState(false);


  // Per-agent + per-session state selectors.
  // messages and sessionStatus are split into granular selectors because
  // they change at different frequencies: messages updates every ~500ms
  // poll cycle during streaming, while sessionStatus only changes on
  // state transitions (idle→streaming→idle).  Keeping them separate
  // prevents sessionStatus-derived values (sending, etc.) from
  // re-evaluating on every poll tick.
  //
  // ADR-050 C2: `currentSessionId` is read EARLY so the live-stream
  // subscription (`useLiveStream`) can target the right session.  The
  // old code bound currentSessionId further below, after a long list
  // of toolbar refs; we keep the early read here so all subsequent
  // selectors (including the adapter live hook) see a stable session
  // id.  This is the same `useChatStore` selector that used to live
  // ~310 lines lower.
  const currentSessionId = useChatStore((s) => selectedAgentId ? s.agentStates[selectedAgentId]?.activeSessionId ?? null : null);
  /** ADR-135 D12 U3: child capsule selected — parent transcript + composer hide. */
  const subagentReadonly = useSubagentReadonlyActive(selectedAgentId ?? "");
  /**
   * ADR-076 §决策 4: is the active session writable by the signed-in
   * account? Resolved by the shared hook so every session-scoped write
   * control in the app asks the same question the same way (see
   * `lib/session-write-access.ts` for why this is a hook, not a prop).
   *
   * Session write controls are disabled rather than hidden: a shared
   * read-only session still needs to *show* which model and workspace it
   * is using.
   */
  const readOnlySession = useActiveSessionReadOnly();
  const messages = useChatStore((s) => {
    if (!selectedAgentId) return EMPTY_MESSAGES;
    const agent = s.agentStates[selectedAgentId];
    if (!currentSessionId) return EMPTY_MESSAGES;
    return agent?.sessionStates[currentSessionId]?.messages ?? EMPTY_MESSAGES;
  });
  // ADR-050 C2: live-stream state (optimisticEntries + isThinking +
  // thinkingContent + assistantStreamingContent + isPinnedToBottom)
  // now lives in chatAdapterStore.  ChatPanel subscribes via
  // `useLiveStream(selectedAgentId, currentSessionId)` and the same
  // shape is forwarded to the v1 components (VirtualMessageList /
  // ExploreBlock) until C5 fully takes over.
  const liveState = useLiveStream(selectedAgentId, currentSessionId);
  // ADR-050 C5: optimisticEntries is no longer needed at ChatPanel level;
  // the send-message duplicate guard reads from adapterSession directly.
  const sessionStatus = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!currentSessionId) return null;
    return agent?.sessionStates[currentSessionId]?.sessionStatus ?? null;
  });
  // Remaining session fields — change infrequently, single selector is fine.
  const sessionState = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!currentSessionId) return null;
    return agent?.sessionStates[currentSessionId] ?? null;
  });
  // ADR-050 C5 (restored): the backend pushes compacting_started/ended and
  // flips isCompacting in sessionState; the chat-list bottom tail indicator
  // was removed together with the VML trailing slots in commit 574f26be.
  // It is re-added here as an in-flow tail row (like the phase indicators)
  // so it never couples to the virtualizer's row count.
  const isCompacting = sessionState?.isCompacting ?? false;
  // ADR-014: iteration-limit / loop-detected pause UX is derived directly
  // from the backend sessionStatus (Paused.detail.reason + message) — no
  // separate store flags from transient events.
  const pausedDetail = sessionStatus?.status === "paused" ? sessionStatus.detail : null;
  const iterationLimitPaused = pausedDetail?.reason === "iteration_limit"
    ? {
        iteration: pausedDetail.iteration ?? 0,
        maxIterations: pausedDetail.max_iterations ?? 0,
        message: pausedDetail.message ?? "Iteration limit reached.",
      }
    : null;
  const loopDetectedPaused = pausedDetail?.reason === "loop_detected"
    ? { message: pausedDetail.message ?? "Loop detected — session paused." }
    : null;
  const serverError = sessionState?.serverError ?? null;
  // Identity-preserving defaults (AGENTS.md): a fresh `{}` / `[]` per render
  // breaks React.memo on every transcript row that receives them.
  const pendingApproval = sessionState?.pendingApproval ?? EMPTY_APPROVALS;
  const pendingQuestions = sessionState?.pendingQuestions ?? EMPTY_QUESTIONS;
  /**
   * ADR-135 D12 U4: child tool approvals are projected onto the parent
   * session_id but their tool_call_id never matches a parent explore row.
   * Render those as standalone cards (AskQuestion already works this way).
   */
  const projectedApprovals = useMemo(() => {
    const toolCallIds = new Set(
      messages
        .filter((m) => m.type === "tool_call" && m.toolCallId)
        .map((m) => m.toolCallId as string),
    );
    return Object.values(pendingApproval).filter((a) => {
      if (!approvalMatchesSession(a, currentSessionId)) return false;
      const id = a.tool_call_id;
      if (id && toolCallIds.has(id)) return false;
      return true;
    });
  }, [pendingApproval, messages, currentSessionId]);
  const [currentQuestionIndex, setCurrentQuestionIndex] = useState(0);
  // Reset to first question when the list changes (new question arrives)
  useEffect(() => {
    if (pendingQuestions.length === 0) {
      setCurrentQuestionIndex(0);
    } else if (currentQuestionIndex >= pendingQuestions.length) {
      setCurrentQuestionIndex(pendingQuestions.length - 1);
    }
  }, [pendingQuestions.length, currentQuestionIndex]);
  const isLoadingSession = sessionState?.isLoadingSession ?? false;
  const loadError = sessionState?.loadError ?? null;
  const todos = sessionState?.todos ?? [];
  /** ADR-099 (design 27 §5.5.5): intents routed into this session while it was
   *  busy (e.g. chat-forwarded messages), mirrored from the backend push. */
  const pendingIntents = sessionState?.pendingIntents ?? [];
  const backgroundShellJobs = sessionState?.backgroundShellJobs ?? [];
  // ADR-050 C5: isAssistantReplying no longer drives a trailing virtual
  // item; the v2 adapter folds the live assistant stream into blocks.
  const isThinking = liveState.isThinking;
  const thinkingStartTime = liveState.thinkingStartTime;
  const thinkingContent = liveState.thinkingContent;
  // ADR-050 C5: assistantStreamingContent / assistantStreamingStartTime
  // are no longer passed to VML — the v2 adapter folds the live assistant
  // stream into blocks (isLive: true) rendered via MessageBubble.

  // ADR-021 + ADR-049: "sending" is derived purely from sessionStatus
  // (backend source of truth). No optimistic flags — the backend pushes
  // session_state within ~50ms.
  //
  // ADR-049: instead of enumerating 4 status strings, use the pure
  // `isProcessing()` derived from `getProcessingPhase()`. The TypeScript
  // compiler will fail if any new processing phase is added without
  // updating the indicator bindings (single source of truth principle).
  const sending = isProcessing(sessionStatus);
  // ADR-049: phase is the single source of truth for indicator visibility.
  // UI banners (waiting / tool_executing / waiting_approval) are derived
  // directly from this — no flag composition. `paused` is intentionally
  // not handled here: DebugPausedBanner / RetryWaitBanner / the
  // iteration-limit & loop-detected banners (derived from Paused.detail)
  // already cover all 4 backend paths to the `Paused` state.
  const phase = getProcessingPhase(sessionStatus);
  const currentModel = sessionState?.model ?? null;
  const currentProvider = sessionState?.provider ?? null;
  const currentAccountId = sessionState?.providerAccountId ?? null;
  const currentReasoningEffort = sessionState?.reasoningEffort ?? null;

  // design 40: external ui_profile / capabilities degrade (null = builtin).
  // Prefer retained AgentMeta; fall back to HTTP `/profiles` when meta is empty.
  const [externalUi, setExternalUi] = useState<ExternalUiPolicy | null>(null);
  const [loginCardDismissed, setLoginCardDismissed] = useState(false);
  const [installCardDismissed, setInstallCardDismissed] = useState(false);
  const [loginHost, setLoginHost] = useState<ExternalLoginHost>("unknown");
  const loginPollGenRef = useRef(0);
  const agentNodeId = selectedAgent?.node_id ?? null;
  const agentNodeLabel = useAgentStore((s) => {
    if (!agentNodeId) return null;
    const node = s.nodes.find((n) => n.node_id === agentNodeId);
    return node?.node_name ?? node?.hostname ?? agentNodeId;
  });
  const refreshExternalUi = () => {
    if (!selectedAgentId) return;
    void loadExternalUiPolicy(
      selectedAgentId,
      selectedAgent?.engine_kind ?? selectedAgent?.agent_id ?? null,
    ).then((policy) => {
      if (policy) setExternalUi(policy);
    });
  };
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      if (!agentNodeId) {
        if (!cancelled) setLoginHost("unknown");
        return;
      }
      try {
        const status = await fetchLocalNodeStatus();
        if (cancelled) return;
        if (status.node_id && status.node_id === agentNodeId) {
          setLoginHost("local");
        } else {
          setLoginHost("remote");
        }
      } catch {
        if (!cancelled) setLoginHost("unknown");
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [agentNodeId]);
  useEffect(() => {
    let cancelled = false;
    loginPollGenRef.current += 1;
    if (selectedAgentId) {
      setLoginCardDismissed(isExternalLoginCardDismissed(selectedAgentId));
      setInstallCardDismissed(false);
    } else {
      setLoginCardDismissed(false);
      setInstallCardDismissed(false);
    }
    const fromMeta = selectedAgent
      ? policyFromAgentMeta(selectedAgent)
      : null;
    if (fromMeta) {
      // Meta has no live detect — paint pickers immediately, then refresh
      // showLoginCard / showInstallCard from `/profiles` (detect-gated).
      setExternalUi(fromMeta);
    } else {
      setExternalUi(null);
    }
    if (!selectedAgentId || !selectedAgent?.alive) {
      return () => {
        cancelled = true;
      };
    }
    // Prefer MQTT engine_kind / package id so a multi-row /profiles answer
    // cannot latch onto catalog rows[0] (antigravity) for a DSH bot.
    void loadExternalUiPolicy(
      selectedAgentId,
      selectedAgent?.engine_kind ?? selectedAgent?.agent_id ?? null,
    ).then((policy) => {
      if (!cancelled && policy) setExternalUi(policy);
    });
    return () => {
      cancelled = true;
    };
  }, [
    selectedAgentId,
    selectedAgent?.alive,
    selectedAgent?.track,
    selectedAgent?.engine_kind,
    selectedAgent?.ui_profile,
    selectedAgent?.capabilities_json,
  ]);

  // User profile fields — subscribed at ChatPanel level and passed as props
  // to MessageBubble so React.memo can detect profile changes (name/avatar
  // edits should update all rendered message bubbles instantly).
  const profileDisplayName = useUserProfileStore((s) => s.profile.displayName);
  const profileAvatarUrl = useUserProfileStore((s) => s.profile.backendAvatarUrl);
  const profileBuiltinAvatarId = useUserProfileStore(
    (s) => s.profile.backendBuiltinAvatarId,
  );
  // ADR-076 §决策 4: the human side of *this* execution session is its
  // initiator, not the logged-in account. The profile above is only the
  // fallback for the viewer's own / pre-accounts sessions — using it
  // unconditionally repainted somebody else's session with the current
  // account's identity after an account switch (t-9764c5fa).
  const activeSessionInitiator = useAgentStore((s) => {
    if (!selectedAgentId || !currentSessionId) return null;
    return (
      s.agents[selectedAgentId]?.sessions.find(
        (x) => x.session_id === currentSessionId,
      )?.initiator ?? null
    );
  });
  const initiatorIdentity = useInitiatorIdentity(activeSessionInitiator);
  const userDisplayName = initiatorIdentity?.displayName ?? profileDisplayName;
  const userAvatarUrl = initiatorIdentity
    ? initiatorIdentity.avatarUrl
    : profileAvatarUrl;
  // `undefined` = "ask the profile store", which is what keeps the viewer's
  // own local icon; an explicit `null` would mean "this person has none".
  const userBuiltinAvatarId = initiatorIdentity
    ? initiatorIdentity.builtinAvatarId
    : (profileBuiltinAvatarId ?? undefined);
  // The initiator side of an execution session is not always a person: an
  // agent-to-agent intent run has an Agent as its initiator, and every turn
  // that arrives in the session is that Agent speaking in markdown. The
  // transcript renders accordingly (`components/chat/speakerBubble.ts`); a
  // `null` identity means "this is me" or a pre-accounts session, both of
  // which are a person.
  const userSpeakerKind: SpeakerKind = initiatorIdentity?.kind ?? "user";
  // Only an Agent resolves to an instance identity, which is what
  // `AgentAvatar` needs as its seed and its cache-buster.
  const userAgentId =
    initiatorIdentity?.kind === "agent" ? activeSessionInitiator : null;
  const userAgentVersion =
    initiatorIdentity?.kind === "agent" ? initiatorIdentity.version : null;

  // Global state and actions — selectors to avoid full-store re-render
  // `effectiveConnection` is the watchdog's 6-state summary (see
  // chatStore.ts §MQTT connection watchdog). It collapses the raw
  // {known, connected, connecting, reconnecting, reason} snapshot into a
  // single value the UI can act on, and self-heals from the
  // Rust-vs-frontend inconsistency that historically left the input box
  // stuck on "正在连接 Agent..." after a wake-recovery webview reload.
  //
  // Note: the legacy `mqttConnected` boolean is still kept on the store
  // for AppLayout.tsx banner logic (see AppLayout.tsx line ~311), but
  // ChatPanel no longer reads it directly — `effectiveConnection` is the
  // single source of truth for the input box state.
  const effectiveConnection = useChatStore((s) => s.effectiveConnection);
  // The non-connected-state countdown lives in the title bar's alert slot
  // (TitleBarAlerts), which reads `staleSince` itself.
  const availableModels = useChatStore((s) => s.availableModels);
  // The depth levels the current model declares (models.dev
  // `reasoning_options`). Undefined = unknown (custom model) -> the generic
  // level set.
  const currentModelReasoningLevels = useMemo(() => {
    if (!currentModel || !currentProvider) return undefined;
    const entry = availableModels.find(
      (m) => m.name === currentModel && m.provider === currentProvider,
    );
    return entry?.reasoning_efforts;
  }, [availableModels, currentModel, currentProvider]);
  // Accounts per provider — feeds the model menu's account level.
  const providerAccounts = useChatStore((s) => s.providerAccounts);
  // Mirrored from this agent's `SessionConfig.llm_availability` retained
  // MQTT topic. Per-agent: each Runtime publishes its own value, and a
  // banner should reflect the CURRENTLY selected agent — not some other
  // agent on the same broker flashing MISSING during a reconnect race.
  // The previous boolean check caused a visible flash on every startup
  // (vault race).
  const llmAvailability = useChatStore(
    (s) =>
      selectedAgentId
        ? (s.agentStates[selectedAgentId]?.llmAvailability ?? "unspecified")
        : "unspecified",
  );
  // Stable function refs
  const {
    sendMessage,
    sendStop,
    setCurrentModel,
    setReasoningEffort,
    continueExecution,
    resolveApproval,
    resolveApprovalByToolCallId,
    clearServerError,
  } = useChatStore.getState();
  // (currentSessionId is already declared above — ChatPanel hoists it
  // to the top of the per-session block so the live-stream subscription
  // can target the right session without a placeholder re-subscribe.)
  const currentScrollKey = selectedAgentId && currentSessionId ? `${selectedAgentId}:${currentSessionId}` : null;
  const gatewayStatus = useGatewayStore((s) => s.status);
  const { activeSkill, clearActiveSkill } = useSkillStore();

  // ── Per-session scope ──────────────────────────────────────────────
  // All mutable state that is scoped to a single session lives in this
  // hook.  On session change the entire scope is atomically reset to
  // defaults, eliminating the class of bugs where per-session refs/state
  // leak across session switches.
  const session = useSessionScope(currentSessionId);
  // One-step send (single source of truth for the composer button AND for
  // `handleSend`): a draft can be sent while a turn is running, an in-flight
  // upload cannot be sent at all.
  const hasUploading = session.pendingAttachedItems.some((p) => p.status === "uploading");
  const hasResolvedItems = session.pendingAttachedItems.some(
    (p) => p.status === "success" && p.item !== undefined,
  );
  const hasDraft = session.inputValue.trim().length > 0 || hasResolvedItems;

  // ── Textarea DOM ref ────────────────────────────────────────────────
  // Needed by:
  //   - onContextMenu / paste handlers (focus check + paste-from-clipboard)
  //   - the global `desktop://file-drop` listener (only attach when the
  //     textarea — or a descendant — has focus; otherwise the drop is
  //     for a different surface, e.g. the workspace tree).
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  // One line when empty, six at most, then the field scrolls.
  useAutoGrowTextarea(textareaRef, session.inputValue);
  // Switch exec session / create / start: ChatPanel keeps its instance across
  // tab picks, so the key (not mount) must drive focus. Null key covers the
  // spinner / start-agent screens that have no composer yet.
  useComposerAutofocus(textareaRef, currentScrollKey);

  // Right-click context menu for the textarea — gives the user a working
  // "Paste / Upload File" menu since Tauri WebViews do NOT render the
  // browser's native textarea context menu by default.
  const textareaMenu = useContextMenu<undefined>();

  // ── OS-level file drop listener ──────────────────────────────────────
  // Tauri v2 captures OS file drag-drop at the Rust layer
  // (`WindowEvent::DragDrop`) and re-emits the absolute paths on
  // `desktop://file-drop`. We dispatch to the same upload pipeline as
  // the paperclip button (`uploadFileAtPath`).
  //
  // Why no activeElement gating: by the time the OS drop event reaches
  // us, the user's textarea may have lost focus to the drag operation
  // itself — Tauri v2 fires `DragDrop::Drop` after the OS notifies the
  // window, which is after focus may have shifted. The chat is also the
  // only realistic drop surface (workspace panels don't have their own
  // OS-drop handler), so we accept every drop and refocus the textarea
  // so the user sees where the pending chips will land.
  //
  // That changed with the Agent library dialog, which accepts dropped
  // `.agent` files itself. `desktop://file-drop` is window-level, so a drop
  // onto the dialog would reach both surfaces and land the package as a chat
  // attachment as well. A modal that handles drops claims the channel while
  // it is mounted (lib/fileDropClaim.ts); we yield while any claim is held.
  //
  // Effect lifetime: set up once on mount, torn down on unmount. The
  // upload handler is read via a ref so the listener closure stays
  // stable (avoids re-subscribing on every render).
  const uploadFileAtPathRef = useRef<((filePath: string) => Promise<void>) | null>(null);
  useEffect(() => {
    // Async listener setup race guard. `listen()` resolves asynchronously;
    // React StrictMode (dev) double-invokes effects, and if the cleanup
    // runs before `listen()` resolves, `unlisten` is still `undefined` —
    // the first subscription is never torn down, leaving TWO live
    // listeners. Every drop then dispatches `uploadFileAtPath` twice,
    // surfacing as two identical attachment chips. `disposed` closes the
    // race: if cleanup ran first, the late-resolved listener cancels
    // itself immediately.
    let disposed = false;
    let unlisten: UnlistenFn | undefined;
    // Event-level dedup: a single OS drop can be re-delivered (duplicate
    // listener, WebView event duplication). The same path set arriving
    // within DEDUP_WINDOW_MS is treated as one drop.
    const DEDUP_WINDOW_MS = 500;
    let lastDropKey = "";
    let lastDropAt = 0;
    (async () => {
      try {
        const fn = await listen<string[]>("desktop://file-drop", (event) => {
          // A mounted modal owns the drop — see the comment above.
          if (isFileDropClaimed()) return;
          const paths = event.payload ?? [];
          if (paths.length === 0) return;
          const key = paths.join("\n");
          const now = Date.now();
          if (key === lastDropKey && now - lastDropAt < DEDUP_WINDOW_MS) {
            log.debug("[ChatPanel] duplicate desktop://file-drop event ignored", { paths });
            return;
          }
          lastDropKey = key;
          lastDropAt = now;
          // Bring the textarea to the front so the user sees where the
          // upload is going (the pending chips appear right above it).
          textareaRef.current?.focus();
          for (const p of paths) {
            void uploadFileAtPathRef.current?.(p);
          }
        });
        if (disposed) {
          // Cleanup ran while we were still subscribing — cancel now.
          fn();
          return;
        }
        unlisten = fn;
      } catch (err) {
        if (!disposed) {
          log.error("[ChatPanel] failed to subscribe to desktop://file-drop", err);
        }
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // ── ADR-041 C4: ChatListAdapter ──────────────────────────────────
  // The single bridge between chatStore (data) and VirtualMessageList (render).
  // Owns: block folding, bidirectional pagination, scroll anchoring,
  // sticky-bottom state, and ensure-renderable (onLayout).
  const adapter = useChatListAdapter(selectedAgentId, currentSessionId);

  // adapterRef/sessionRef no longer needed - handleScroll and pagination
  // timer are owned by useScrollController, which has direct access to
  // adapter and containerRef.

  // Auto-collapse todo list when all tasks are completed
  useEffect(() => {
    if (todos.length === 0) return;
    if (todos.every(t => t.status === "completed")) {
      session.setTodosCollapsed(true);
    }
  }, [todos, session.setTodosCollapsed]);

  const messagesContainerRef = useRef<HTMLDivElement>(null);
  // Last known scrollTop — captured BEFORE DOM mutation each commit.
  //
  // useInsertionEffect runs in the commit phase, BEFORE the mutation step
  // (VML unmount/mount).  At this point the previous VirtualMessageList is
  // still in the DOM and container.scrollTop reflects the user’s real
  // position.  This ref is read by the snapshot-write cleanup below, which
  // runs AFTER mutation — by then the previous VML has been removed, the
  // container is empty, and the browser has clamped container.scrollTop to 0.
  //
  // Without this ref, every session switch would snapshot scrollOffset=0 and
  // the user would be restored to the TOP of every previously-visited session.
  const lastScrollTopRef = useRef(0);
  const lastScrollHeightRef = useRef(0);
  /** Content-derived blockId of the first visible block (data-driven restoration). */
  const lastFirstVisibleBlockIdRef = useRef<string | null>(null);
  /** Absolute message index of the first visible block (see
   *  ./blockMessageIndex.ts). Pagination cursor — never a block index. */
  const lastFirstVisibleMsgIdxRef = useRef<number | null>(null);
  /** Pixels into that block (see ChatScrollSnapshot.blockOffset). */
  const lastBlockOffsetRef = useRef<number>(0);
  /** Adapter messageOffset at the time of the last scroll event (for snapshot). */
  const lastMessageOffsetRef = useRef<number | null>(null);
  /**
   * Viewport height captured while the container was still mounted.  The
   * snapshot writer runs in a useLayoutEffect CLEANUP, after React detached
   * the ref and the browser reports clientHeight = 0 for a detached element;
   * reading it live then would make every row look fully visible, pinning the
   * restored position to the top.  Both ref-capture sites below refresh this.
   */
  const lastClientHeightRef = useRef(0);
  useInsertionEffect(() => {
    // GUARD: only update refs when the current session has rendered blocks.
    // During a session switch the new session's adapter has NO blocks yet
    // (data not loaded).  Without this guard, useInsertionEffect (which
    // fires BEFORE useLayoutEffect cleanup) would overwrite the refs with
    // 0/null — causing the snapshot-write cleanup to save garbage
    // (scrollOffset=0, firstVisibleMessageIndex=null) instead of the old
    // session's actual position.
    //
    // For small sessions (content fits viewport, no scrollbar), onScroll
    // never fires — this effect is the ONLY ref updater.  The guard
    // `adapter.blocks.length > 0` correctly allows updates for small
    // sessions WITH data while blocking the empty-session-switch render.
    if (adapter.blocks.length > 0) {
      const container = messagesContainerRef.current;
      if (container) {
        lastScrollTopRef.current = container.scrollTop;
        lastScrollHeightRef.current = container.scrollHeight;
        lastClientHeightRef.current = container.clientHeight;
      }
      // ONE query for the whole reading position: the block, the reader's
      // offset inside it, and (translated here, where both cursors are in
      // scope) the absolute message index pagination needs.
      const anchor = vmlRef.current?.getScrollAnchor();
      if (anchor) {
        lastFirstVisibleBlockIdRef.current = anchor.blockId;
        lastBlockOffsetRef.current = anchor.offsetWithinBlock;
        lastFirstVisibleMsgIdxRef.current = absoluteMessageIndexAt(
          adapter.blocks,
          anchor.index,
          adapter.messageOffset,
        );
      }
      lastMessageOffsetRef.current = adapter.messageOffset;
    }
  });
  /** Timestamp of the last compositionEnd event. On macOS WKWebView, compositionEnd
   *  fires BEFORE the keydown(Enter) that confirmed the IME selection, so
   *  isComposing is already false when keydown runs. We use a time-window
   *  check instead: if compositionEnd happened within the last 300ms, the
   *  Enter was almost certainly an IME confirmation, not a send intent. */
  const lastCompositionEndRef = useRef(0);
  /**
   * Imperative handle to VirtualMessageList. Exposes data-derived queries
   * about the rendered MessageBlock layout. Used here by handleScroll to pick
   * the "anchorToUser" block (the first visible block at the moment the
   * user scrolls near the top) BEFORE triggering loadMoreOlderMessages.
   * No pixel math, no estimateSize-based heuristic — a pure data lookup.
   */
  const vmlRef = useRef<VirtualMessageListHandle | null>(null);

  // ADR-009 §V-Q: server-side name only (no localStorage override).
  const agentName = selectedAgent?.name;

  // Read saved scroll snapshot for data-driven restoration.
  // The snapshot carries { atBottom, firstVisibleBlockId } and is consumed
  // by useScrollController to call scrollToBottom() or scrollToBlockId().
  const scrollSnapshot = currentScrollKey
    ? chatScrollSnapshots.get(currentScrollKey)
    : undefined;
  // ADR-041 C4 / ADR-050 C5: messageBlocks comes from the v2 adapter.
  // No trailing extra items (replying / compacting / working indicators)
  // - the virtualizer count === messageBlocks.length.  Live streaming
  // content is folded into blocks by the adapter (isLive: true).
  const messageBlocks = adapter.blocks;
  // Turns are the transcript's navigation unit: one mark per exchange instead of
  // a proportional scroll fraction, and a click target that names content rather
  // than a pixel.
  //
  // WHICH turns exist is the server's answer, kept in the store's ledger
  // (`GET /turns`) — NOT folded out of `messageBlocks`. That fold truncated every
  // turn a page boundary cut through, so the rail's length followed the scroll
  // position: a fresh session drew a handful of marks and "grew" them as the
  // reader scrolled. The ledger knows `turn_total` from the first request.
  const turnLedger = adapter.turnLedger;
  const [activeTurnIndex, setActiveTurnIndex] = useState<number | null>(null);
  // An explicit click on the rail is AUTHORITATIVE until the reader scrolls
  // again. The measurement reads the top edge, so a click that lands the chosen
  // turn's head there agrees with it — but not in the two cases where scrolling
  // cannot honour the request: the chosen turn is the last one (the viewport hits
  // the bottom before its head reaches the top) or the window is too short. The
  // pin states the INTENT, and intent outranks inference; it is released by the
  // next wheel / pointer-down, i.e. the moment the reader takes over. It never
  // has to be validated against a window, because a turn index is an address in
  // the session, not in the cache.
  const [pinnedTurnIndex, setPinnedTurnIndex] = useState<number | null>(null);
  const railActiveIndex = pinnedTurnIndex ?? activeTurnIndex;
  // A pin names a turn of ONE session; carrying it across a switch would leave
  // the rail parked on a mark of the previous session.
  useEffect(() => {
    setPinnedTurnIndex(null);
    setActiveTurnIndex(null);
  }, [currentScrollKey]);
  const ledgerRef = useRef(turnLedger);
  ledgerRef.current = turnLedger;
  const railRef = useRef<TurnRailHandle | null>(null);
  const pinnedTurnIndexRef = useRef<number | null>(null);
  pinnedTurnIndexRef.current = pinnedTurnIndex;
  /**
   * Whether a clicked turn is still IN FLIGHT — its rows being fetched, or its
   * block not yet scrolled to.
   *
   * The pin exists for exactly that window: between the click and the viewport
   * actually arriving on that turn, the measurement still describes the old
   * position, so following it would snap the rail back and then forward again.
   * Once the flight is over the pin has no claim: the mark must describe what
   * the reader is looking at, and a pin that outlives the flight is the mark
   * drifting away from the transcript.
   */
  const turnFlightRef = useRef(false);

  /**
   * Whether the viewport shows the NEWEST content — the one case where the
   * active turn is a fact rather than a measurement.
   *
   * Pixel majority is an inference and, at the end of a transcript, a wrong one:
   * the last exchange is often a short reply under a long one, so the turn being
   * READ owns fewer pixels than the turn above it and the marker sat one or two
   * marks off the bottom. "At the newest content" is exactly `scrollTop` at the
   * bottom AND nothing newer left unloaded (`isAtTail`), and there the active
   * turn can only be the last one.
   */
  const isViewportAtNewest = useCallback((): boolean => {
    if (!adapter.isAtTail()) return false;
    const el = messagesContainerRef.current;
    if (!el) return false;
    // To the last ROW, not to the bottom of the scroller: the blank under the
    // last row is not transcript. ./lib/transcriptBottomSpace.ts owns the rule.
    return contentBottomGap(el) <= RAIL_BOTTOM_SLACK_PX;
  }, [adapter.isAtTail]);

  /**
   * The rail's position, as ONE continuous coordinate.
   *
   * The viewport top is a pixel, the session is a list of raw rows, and the rail
   * is a strip with one row per turn: `fractionalRawRowAt` converts the first into
   * the second, `turnPositionAtRow` into the third — as a FRACTIONAL turn index.
   * The integer part is the mark, the fraction is the strip's displacement, so a
   * scroll of one pixel moves the strip by a fraction of a row and the mark
   * changes exactly when that row is complete. Nothing is animated and nothing can
   * get out of step, which is what "the rail should move pixel by pixel" means.
   *
   * `null` = no measurement (mid-rebuild, virtualizer empty, a row the ledger does
   * not cover yet): the caller then leaves the rail as it is rather than blanking
   * it for a frame.
   */
  const measureRail = useCallback((): { mark: number; offsetPx: number } | null => {
    // At the newest content the answer is a FACT, not a measurement: the last
    // exchange is often shorter than the viewport, so its own message never
    // reaches the top edge and the coordinate below would name the turn above
    // it. Nothing is in flight either — the window is parked at the tail.
    if (isViewportAtNewest() && ledgerRef.current.turnTotal > 0) {
      return { mark: ledgerRef.current.turnTotal - 1, offsetPx: 0 };
    }
    const anchor = vmlRef.current?.getScrollAnchor();
    if (!anchor) return null;
    const row = fractionalRawRowAt(
      adapter.blocks,
      anchor.index,
      adapter.messageOffset,
      anchor.blockHeight > 0 ? anchor.offsetWithinBlock / anchor.blockHeight : 0,
    );
    const position = turnPositionAtRow(ledgerRef.current, row);
    if (position === null) return null;
    return {
      mark: Math.floor(position),
      offsetPx: railSlideOffsetPx(ledgerRef.current, position, RAIL_ROW_PITCH_PX),
    };
  }, [adapter, isViewportAtNewest]);

  // Every turn of the session — NOT a slice. The rail owns its window
  // (`railWindow`), and handing it a pre-sliced list pins that window to zero
  // width of travel (see `railMarks`): the column then cannot slide, which is
  // what "the marks jump instead of moving" looked like. Memoized on the ledger,
  // so a stream delta (which rebuilds blocks) does not rebuild the list.
  const railMarkList = useMemo(() => railMarks(turnLedger), [turnLedger]);

  // First measurement of the active turn.
  //
  // The rail's highlight otherwise appears on the first SCROLL event, and a
  // session short enough to fit the viewport never scrolls: the marks arrive,
  // nothing is highlighted, and the reader sees a rail with no position at all.
  // Re-measured whenever the ledger gains spans (which is what makes the answer
  // possible at all), and it stops as soon as a turn is known — after that the
  // scroll handler owns it.
  useEffect(() => {
    if (messageBlocks.length === 0) return;
    const measured = measureRail();
    if (measured === null) return;
    setActiveTurnIndex((prev) => (prev === measured.mark ? prev : measured.mark));
    railRef.current?.setOffsetPx(measured.offsetPx);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeTurnIndex, messageBlocks, adapter.messageOffset, turnLedger, measureRail]);

  // ADR-081 §4.2: conversation-hit locate — scroll to + briefly highlight
  // the block containing the target raw message (pendingLocate is set by
  // chatStore.locateMessage and auto-cleared after 5s).
  const pendingLocate = sessionState?.pendingLocate ?? null;
  const [highlightBlock, setHighlightBlock] = useState<number | null>(null);
  useEffect(() => {
    if (
      !pendingLocate ||
      pendingLocate.sessionId !== currentSessionId ||
      messageBlocks.length === 0
    ) {
      setHighlightBlock(null);
      return;
    }
    // Map the raw messages[] index to the folded block that contains it.
    // t-01412679: pass the RAW coordinate (+ the window's raw base) rather
    // than the array index — a stub row compresses N raw entries into one
    // array slot, so array math would land the locate on the wrong block.
    const rawBase = sessionState?.messageOffset ?? 0;
    const targetBlock = blockIndexOfRawMessage(messageBlocks, pendingLocate.messageIndex, rawBase);
    if (targetBlock >= 0) {
      vmlRef.current?.scrollToIndex(targetBlock);
      // One fact, two consumers: `highlightBlock` draws the flash AND tells a
      // collapsed lazy block to open itself (and pull its detail). Deriving
      // the second from the first is why there is no "opened" bookkeeping to
      // leak — the hint expires with `pendingLocate`, exactly like the flash,
      // so a block the reader collapsed by hand stays collapsed on the next
      // remount (t-01412679).
      setHighlightBlock(targetBlock);
      return;
    }
    // Target not in any rendered block (extreme edge — e.g. live buffer
    // before history lands): leave the highlight off, session is open.
    setHighlightBlock(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingLocate, currentSessionId, messageBlocks]);

  // The turn a restore loaded, plus the window it landed in — the controller's
  // fallback target when the SAVED block id is not in that window (see
  // `resolveFallbackBlockId`). Refs, not state: the resolver runs at landing
  // time and must read the window that exists then, not the one this render saw.
  const restoredTurnRef = useRef<number | null>(null);
  const fallbackWindowRef = useRef({
    blocks: adapter.blocks,
    offset: adapter.messageOffset,
    ledger: adapter.turnLedger,
  });
  fallbackWindowRef.current = {
    blocks: adapter.blocks,
    offset: adapter.messageOffset,
    ledger: adapter.turnLedger,
  };

  const scrollController = useScrollController({
    containerRef: messagesContainerRef,
    adapter,
    vmlRef,
    sessionKey: currentScrollKey,
    initialAtBottom: scrollSnapshot?.atBottom,
    initialFirstVisibleBlockId: scrollSnapshot?.firstVisibleBlockId,
    initialBlockOffset: scrollSnapshot?.blockOffset ?? undefined,
    // The saved block may not exist in the restored turn's window (the fold
    // names blocks from a page boundary), so name the turn's head as the
    // intermediate target. Without it the restore fell back to the tail, which
    // reads as "it went somewhere else entirely".
    resolveFallbackBlockId: () => {
      const turn = restoredTurnRef.current;
      if (turn === null) return null;
      const { blocks, offset, ledger } = fallbackWindowRef.current;
      const meta = ledger.known.get(turn);
      if (!meta) return null;
      return firstBlockIdOfTurn(blocks, offset, meta);
    },
    // "Executing" is the same signal the send button reads: an idle session
    // has no output to follow.
    isExecuting: sending,
  });

  // ScrollController owns pagination, scroll-arrow visibility, and init-scroll
  // restoration via the data-driven snapshot { atBottom, firstVisibleBlockId }.
  /**
   * The turn a rail click should land on once its window has landed.
   *
   * A turn that is not loaded cannot be scrolled to before its rows exist, so
   * the click records the TURN and an effect below performs it when the blocks
   * arrive. A turn index — not a block id — because the load rebuilds the block
   * window, and only the turn survives that rebuild: its block is derived from
   * the new window when the effect runs.
   */
  const [pendingTurnScroll, setPendingTurnScroll] = useState<number | null>(null);

  /**
   * A rail click: scroll to the turn if it is here, otherwise fetch it and
   * scroll when it arrives.
   *
   * This is the whole point of addressing turns on the server: an unloaded turn
   * is a known address (`offset = turnIndex`), not a guess at which page holds
   * it. The old window-based model could only jump within what it had already
   * loaded, which is why clicking a distant mark did nothing until the reader
   * had scrolled there by hand.
   */
  const handleSelectTurn = useCallback(async (turnIndex: number) => {
    setPinnedTurnIndex(turnIndex);
    // The reader chose a place in the history: stop following the tail, and do
    // NOT stamp this as scroll input — a click whose landing happens to sit near
    // the bottom must not re-arm auto-follow, or the next content event yanks the
    // transcript to the end of the conversation.
    scrollController.leaveFollowMode();
    scrollController.noteProgrammaticPosition();
    if (!selectedAgentId || !currentSessionId) return;
    const meta = useChatStore.getState()
      .agentStates[selectedAgentId]?.sessionStates[currentSessionId]?.turnLedger.known.get(turnIndex);
    // Already loaded: a plain block scroll, no request at all. The turn key is a
    // MESSAGE id, so it must be translated into the block that message sits in —
    // handing the key to scrollToBlockId never matches a block id, and the click
    // then silently does nothing.
    if (meta) {
      const loadedId = firstBlockIdOfTurn(messageBlocks, adapter.messageOffset, meta);
      if (loadedId && vmlRef.current?.scrollToBlockId(loadedId, 0)) {
        // Landed synchronously: the flight is over before the scroll event that
        // will measure it, so that event releases the pin (see the scroll
        // handler) and the mark goes back to describing the viewport.
        turnFlightRef.current = false;
        return;
      }
    }
    turnFlightRef.current = true;
    const key = await adapter.loadTurnWindow(turnIndex);
    if (key === null) {
      // Past the end (the session is shorter than the mark implied): drop the
      // pin so the rail returns to following the transcript.
      turnFlightRef.current = false;
      setPinnedTurnIndex(null);
      return;
    }
    setPendingTurnScroll(turnIndex);
  }, [adapter.loadTurnWindow, adapter.messageOffset, currentSessionId, messageBlocks, scrollController, selectedAgentId]);

  // Perform a pending turn scroll once its rows are in the block window.
  useEffect(() => {
    if (pendingTurnScroll === null) return;
    const meta = turnLedger.known.get(pendingTurnScroll);
    if (!meta) return;
    const blockId = firstBlockIdOfTurn(messageBlocks, adapter.messageOffset, meta);
    if (blockId === null) return;
    if (vmlRef.current?.scrollToBlockId(blockId, 0)) {
      turnFlightRef.current = false;
      setPendingTurnScroll(null);
      scrollController.noteProgrammaticPosition();
    }
  }, [pendingTurnScroll, messageBlocks, turnLedger, adapter.messageOffset, scrollController]);

  /**
   * The hover bubble for a turn: its opening human message plus the start of the
   * reply. `null` when the turn is not loaded (nothing to preview) or carries no
   * text — the rail then shows no bubble rather than an empty box.
   */
  const handleTurnPreview = useCallback(
    (turnIndex: number) => previewOf(turnLedger, turnIndex),
    [turnLedger],
  );

  // A new exchange opens a new turn, so the ledger's `turn_total` is now one
  // short and the rail would stop one mark before the turn being read. The
  // trigger contract lives in ./useTurnTotalProbe (one probe per exchange, keyed
  // on the data edge and on the stable action, never on the facade object) —
  // hence the action surface here rather than a member of `adapter`.
  const actions = useChatListActions(selectedAgentId, currentSessionId);
  useTurnTotalProbe(adapter.newestUserRowId, actions.ensureTurnTotals);

  // Persist scroll state across top-level navigation.  AppLayout unmounts the
  // whole chat subtree for Settings/Harness/Docs/Projects, so component-local
  // refs and the virtualizer's internal offset are lost otherwise.
  //
  // deps=[currentScrollKey]: only save snapshot when session changes or when the
  // component unmounts.  Without deps the cleanup would fire on *every* re-render
  // (e.g. loadSessionMessages → isLoadingSession → re-render), overwriting the
  // unmount snapshot with a transient scrollOffset=0.
  useLayoutEffect(() => {
    // This closure is captured when the key CHANGES, so it carries the
    // OUTGOING session — the one being snapshotted when this cleanup fires.
    const sessionId = currentSessionId;
    const agentId = selectedAgentId;
    return () => {
      const key = currentScrollKey;
      if (!key) return;

      // `sending` in this closure is frozen at the moment the key changed, so
      // a stream started while the user sat in the session is invisible to it.
      // Read the status from the store by id at write time instead.
      const status =
        agentId && sessionId
          ? useChatStore.getState().agentStates[agentId]?.sessionStates[sessionId]?.sessionStatus
          : null;
      // Never snapshot a view the user never saw. If the init-scroll effect
      // never managed to position the container (remount raced the virtualizer
      // attaching its scroll element), the refs below hold the pre-position
      // scroll-top-0 reading; persisting that would pin this session to the
      // top on every later return.
      // Exception: a session left while processing always restores to the
      // bottom (atBottom is forced true below), so writing it is safe even
      // when this visit's init-scroll gave up — otherwise one give-up keeps
      // an older, possibly atBottom=false snapshot alive for every later
      // visit (a stale-restore loop that makes the bug self-reinforcing).
      //
      // ORDERING DEPENDENCY: this reads `isPositioned()` while the outgoing
      // session's flag is still set, because React runs every layout-effect
      // CLEANUP of this fiber before any of its bodies — useScrollController's
      // session-switch reset (which clears the flag) is a body and therefore
      // lands after this.  That is also why the reset must stay a plain body
      // and never be refactored into a cleanup: it would then run first and
      // silently drop the snapshot on every single session switch.
      if (!scrollController.isPositioned() && !isProcessing(status)) return;

      // Read from the guarded refs.  These hold the OLD session's
      // last-known values because:
      //   - onScroll updates them during user interaction (primary)
      //   - useInsertionEffect updates them ONLY when the container has
      //     content (guard prevents overwrite on session-switch render)
      const scrollOffset = lastScrollTopRef.current;
      const scrollHeight = lastScrollHeightRef.current;
      const firstVisibleBlockId = lastFirstVisibleBlockIdRef.current;
      // Captured while the container was still mounted — reading
      // messagesContainerRef here gives 0 (detached), which would make every
      // row look fully visible and restore at the top.
      const clientHeight = lastClientHeightRef.current;
      const distFromBottom = contentBottomGap({
        scrollHeight,
        scrollTop: scrollOffset,
        clientHeight,
      });
      const savedLedger = useChatStore.getState()
        .agentStates[selectedAgentId ?? ""]?.sessionStates[currentSessionId ?? ""]?.turnLedger;
      const savedTurn = savedLedger && lastFirstVisibleMsgIdxRef.current != null
        ? savedLedger.known.get(lastFirstVisibleMsgIdxRef.current) ?? null
        : null;
      // TEMP-DIAGNOSTIC (scroll-restore root-cause probe): the decision and the
      // numbers behind it, written once per session switch away.
      log.warn("[scroll-restore] snapshot", {
        key,
        atBottom: isProcessing(status) || distFromBottom <= 120,
        distFromBottom: Math.round(distFromBottom),
        scrollOffset: Math.round(scrollOffset),
        scrollHeight: Math.round(scrollHeight),
        clientHeight: Math.round(clientHeight),
        positioned: scrollController.isPositioned(),
        status,
        firstVisibleBlockId,
        firstVisibleMessageIndex: lastFirstVisibleMsgIdxRef.current,
      });
      setScrollSnapshot(key, {
        atBottom: isProcessing(status) || distFromBottom <= 120,
        firstVisibleBlockId,
        messageOffset: lastMessageOffsetRef.current,
        firstVisibleMessageIndex: lastFirstVisibleMsgIdxRef.current,
        blockOffset: lastBlockOffsetRef.current,
        turnIndex: savedTurn?.turnIndex ?? null,
        turnKey: savedTurn?.turnKey || null,
        turnTotal: savedLedger ? savedLedger.turnTotal : null,
      });
    };
  }, [currentScrollKey]);

  /**
   * Put the transcript back where the reader left it, in TURN units.
   *
   * The order is deliberate:
   *
   *   1. Ask the server how many turns the session has (`limit=0`, no rows).
   *      Without it there is no way to tell whether a saved index still means
   *      what it meant.
   *   2. If the saved snapshot names a turn, load THAT TURN — never a guess at a
   *      page from a message index. A page guess is what used to land restores
   *      "many records above" the reader: the guess rounds to a page boundary and
   *      the saved block is not in the page that boundary loaded.
   *      The saved `turnKey` verifies the index; matching `turnTotal` skips the
   *      verification, since nothing can have been inserted above it.
   *   3. Fall back to the message-index path (a snapshot written before turns
   *      existed, or a log that changed under us), then to the tail.
   *
   * The intra-turn position is not lost: the fetched window holds the WHOLE
   * turn, so the controller's `scrollToBlockId(firstVisibleBlockId, blockOffset)`
   * — which runs as soon as blocks arrive — lands on the exact row and offset.
   */
  const restoreAt = useCallback(
    async (
      agentId: string,
      sessionId: string,
      snap: ChatScrollSnapshot | undefined,
    ): Promise<void> => {
      await adapter.ensureTurnTotals();
      restoredTurnRef.current = null;
      if (snap !== undefined && !snap.atBottom) {
        const wantTurn = snap.turnIndex;
        if (wantTurn !== null) {
          const sessionState = useChatStore.getState().agentStates[agentId]?.sessionStates[sessionId];
          const total = sessionState?.turnLedger.turnTotal ?? 0;
          // Equal totals ⇒ the turn sequence is as it was, so the saved index is
          // an exact address and no round trip is wasted verifying it.
          const trusted = snap.turnTotal !== null && snap.turnTotal === total;
          // Named before the await so the controller's fallback (the turn head)
          // is available for the window this load lands.
          restoredTurnRef.current = wantTurn;
          const key = await adapter.loadTurnWindow(wantTurn);
          if (key !== null && (trusted || snap.turnKey === null || key === snap.turnKey)) return;
          restoredTurnRef.current = null;
        }
        if (snap.firstVisibleBlockId && snap.firstVisibleMessageIndex != null) {
          await adapter.loadPageForBlockId(snap.firstVisibleBlockId, snap.firstVisibleMessageIndex);
          return;
        }
      }
      await adapter.loadInitialPage();
    },
    [adapter.ensureTurnTotals, adapter.loadTurnWindow, adapter.loadPageForBlockId, adapter.loadInitialPage],
  );

  // ── Session load coordinator (mount + session switch) ────────────
  // Single effect that restores the active session whenever the selected
  // agent, its lifecycle, or the active session changes. Previously two
  // effects ("atomized mount" + "session switch") implemented this split
  // across `isInitialLoad` mutex writes; the mutex existed only to stop
  // them racing each other. Now one coordinator handles every transition
  // (mount / agent switch / session switch) exactly once, and StrictMode
  // double-runs coalesce in the single-flight store paths
  // (`openSession` / `ensureLatestInCache`).
  const prevAgentIdRef = useRef<string | null>(null);
  const prevSessionIdRef = useRef<string | null>(null);

  useEffect(() => {
    if (!selectedAgentId) return;
    const agentMeta = useAgentStore.getState().agents[selectedAgentId]?.meta;
    if (agentMeta?.lifecycle !== "sessions_ready") return; // ADR-085: capability gate

    // Read the react-tracked session id (same value the coordinator's
    // deps carry) so a session landing in chatStore re-fires the effect.
    const currentSessId = currentSessionId;
    if (!currentSessId) {
      log.debug("[ChatPanel:session-load] no active session, deferring...");
      return;
    }

    // Close session panel on agent switch (UX nicety)
    if (prevAgentIdRef.current !== null && prevAgentIdRef.current !== selectedAgentId) {
      useAgentStore.getState().reset();
    }
    // Capture the outgoing agent BEFORE overwriting the ref — the release
    // block below needs it (the session being left belongs to that agent).
    const prevAgent = prevAgentIdRef.current ?? selectedAgentId;
    prevAgentIdRef.current = selectedAgentId;

    // Release the previous session's resources (memory cleanup).
    // We do this BEFORE loading the new session so the memory is freed
    // before the new data arrives.
    //
    // Two pieces:
    //   1. `messages[]` - released unconditionally via clearSessionMessages.
    //   2. `chatAdapterStore.sessions[prevKey]` - released ONLY when the
    //      previous session is not actively streaming. If the user switched
    //      away mid-stream, the rolling `assistantStream` / `thinkingStream`
    //      ChatMessage objects are still in flight; dropping them would lose
    //      the live preview when the user switches back. Once stream ends,
    //      `record_complete` lands in `messages[]` and the next switch-away
    //      will release the (now-stale) adapter entry.
    // The session being left belongs to the PREVIOUS agent, not
    // `selectedAgentId` — on an agent switch this effect already runs with
    // the new agent id, so keying the release by `selectedAgentId` made it
    // a no-op on (newAgent, oldSessionId): the outgoing session's messages
    // and adapter blocks survived.  Coming back then hit the init-scroll
    // effect with blocksLen > 0 on the very first commit, opening the
    // handleScroll gate while the switch's scroll-event storm was still
    // in flight (the probabilistic "doesn't restore to bottom" race).
    const prevId = prevSessionIdRef.current;
    if (prevId && prevId !== currentSessId) {
      useChatStore.getState().clearSessionMessages(prevAgent, prevId);
      const prevAdapter = getChatAdapterSession(prevAgent, prevId);
      if (!prevAdapter.isAssistantReplying && !prevAdapter.isThinking) {
        releaseAdapterSession(prevAgent, prevId);
      }
    }
    prevSessionIdRef.current = currentSessId;

    const chatStore = useChatStore.getState();
    const ss0 = chatStore.agentStates[selectedAgentId]?.sessionStates[currentSessId];
    const existingMessages = ss0?.messages;
    // ADR-050 C2: optimistic overlay now lives in chatAdapterStore.
    // The mount guard's "has data?" check is widened to include the
    // adapter's optimistic entries (most often a freshly-sent user
    // message that the HTTP refresh hasn't echoed back yet).
    const adapterSession = getChatAdapterSession(selectedAgentId, currentSessId);
    const existingOptimistic = adapterSession.optimisticEntries;
    // Treat the union as "has data" — a freshly-sent optimistic user
    // message MUST NOT cause a redundant reload. The load path will
    // overwrite `messages[]` with whatever the server says; the merge
    // step inside `loadSessionMessages` will then reconcile the
    // overlay (P0-2 invariant).
    const hasMessages = !!(
      (existingMessages && existingMessages.length > 0) ||
      (existingOptimistic && existingOptimistic.length > 0)
    );

    log.debug("[ChatPanel:session-load] restore start", {
      agentId: selectedAgentId,
      sessionId: currentSessId,
      hasMessages,
    });

    // ADR-033: connectStream removed — MQTT connection is managed by Rust backend.
    // Gate the "skip reload" branch on cache integrity too: after a
    // clearSessionMessages the cache may be PARTIALLY repopulated by
    // background record_complete writes (messagesStale=true) — those
    // tail records must not mask the missing older history, so force a
    // full load until a real HTTP window has landed.
    if (!hasMessages || ss0?.messagesStale) {
      // 2a. No messages in store — load from backend (first mount or new session).
      // The scroll controller handles positioning after blocks arrive:
      // scrollToBottom() for atBottom/no-snapshot, scrollToBlockId() for browsing.
      // If the user was browsing history, load the page at their saved position
      // so the controller can restore via scrollToBlockId.  Otherwise load tail.
      const mountSnap = chatScrollSnapshots.get(`${selectedAgentId}:${currentSessId}`);
      restoreAt(selectedAgentId, currentSessId, mountSnap)
        .then(() => chatStore.loadSession(selectedAgentId, currentSessId))
        .finally(() => {
          log.debug("[ChatPanel:session-load] restore done (full)", {
            agentId: selectedAgentId,
            sessionId: currentSessId,
            messageCount: useChatStore.getState().agentStates[selectedAgentId]?.sessionStates[currentSessId]?.messages?.length ?? 0,
          });
        });
    } else {
      // 2b. Messages already in store (nav-back: same agent, same session).
      //     No reload needed — messages survive in zustand across unmount.
      //     The turn ledger may still be empty (it is released with the message
      //     window), so ask for the count: a rail with no marks is the one thing
      //     this path must not leave behind.
      void adapter.ensureTurnTotals();
      chatStore.loadSession(selectedAgentId, currentSessId);
      log.debug("[ChatPanel:session-load] restore done (incremental)", {
        agentId: selectedAgentId,
        sessionId: currentSessId,
        messageCount: existingMessages.length,
      });
    }
  }, [selectedAgentId, currentSessionId, selectedAgent?.lifecycle]);

  // ── Scroll restoration ──
// Handled by ScrollController init-scroll: scrollToBottom() when atBottom
// or no snapshot, scrollToBlockId() when restoring a browsing position.

  // ── Retry session load ──────────────────────────────────────────
  // Called from VirtualMessageList when user clicks retry on load error.
  const handleRetryLoadSession = useCallback(() => {
    if (!selectedAgentId || !currentSessionId) return;
    const retrySnap = chatScrollSnapshots.get(`${selectedAgentId}:${currentSessionId}`);
    void restoreAt(selectedAgentId, currentSessionId, retrySnap);
  }, [selectedAgentId, currentSessionId, restoreAt]);

  // ADR-041 C4: Pagination state (hasOlder, hasNewer, isLoading) and
  // actions (loadBefore, loadAfter, jumpToLatest) are now managed by the
  // adapter. ChatPanel no longer reads messageOffset/messageLimit/messageTotal
  // or defines handleNeedMore.

  // ── Scroll actions ──
  // scrollToBottom, scrollToTop, handleScroll, and the pagination timer
  // are all owned by useScrollController.  The controller's jumpToBottom
  // and jumpToTop set the state machine to 'jumping' (preventing
  // concurrent scroll operations) and delegate to adapter.jumpToLatest/
  // jumpToOldest.  The jump target effect in the controller handles the
  // actual scroll after data arrives.

  const handleSend = async () => {
    const content = session.inputValue.trim();

    // The button stays enabled when empty; an empty click is a silent
    // no-op — no "message is empty" toast, it fired on fast-typing
    // misclicks and annoyed more than it helped.
    if (!hasDraft) return;
    if (!selectedAgentId || hasUploading) return;

    // One-step send. `sending` no longer blocks the send: a message typed
    // into a surface that is showing a running turn is sent immediately with
    // `interrupt`, and the Runtime hands it over FIRST and only then aborts
    // the turn that was running — the effect the user used to assemble with
    // two clicks (park the draft, then press stop again) minus the parking.
    //
    // `sending` is the backend's phase (`isProcessing(sessionStatus)`), the
    // freshest fact the client has. It can lag the last `session_state` push
    // by a frame, and the two errors are not symmetric: a needless
    // `interrupt` aborts a retired generation (a no-op), while a missing one
    // only delays the message to the next turn — the old behaviour, never a
    // lost message.
    const interrupt = sending;

    // Collect resolved (success) AttachedItem[] for the optimistic bubble
    // and the MQTT `attached_items` payload. Backfill workspace refs
    // (`attached_file` / `attached_selection` / `attached_folder`) are
    // already AttachedItem-shaped so no post-processing is needed.
    const attachedItems = session.pendingAttachedItems
      .filter((it) => it.status === "success" && it.item !== undefined)
      .map((it) => it.item!) as AttachedItem[];
    // Snapshot before clearComposerDraft — that path also clears activeSkill.
    const skillName = activeSkill?.name;

    // sendMessage is async but we fire-and-forget here.
    // The store handles all state updates internally.
    //
    // If the user is scrolled up, jump to the latest page first.  This
    // resets messageOffset to 0 so the optimistic insert in sendMessage
    // (`appendOptimisticUserMessage` in chatStore) merges into a
    // contiguous tail window when the next HTTP response lands.  We
    // delegate to scrollController.jumpToBottom (same code path as the
    // arrow button) so the state machine transitions through
    // "jumping" while the data loads, blocking the pagination timer
    // from racing with ensureLatestInCache.
    //
    // Input is cleared immediately for responsiveness; the actual send
    // waits for the jump to complete. clearComposerDraft also drops the
    // parked cache entry so switching away mid-flight cannot resurrect a
    // message that already left the box.
    session.clearComposerDraft();

    // Sending is the one unambiguous "take me to the newest message" gesture a
    // chat has, so it re-claims the follow unconditionally — AgentChatView and
    // GroupChatPanel both call `stickNow()` here for the same reason. Gating
    // this on `messageOffset > 0` (history paged back) left the reader who was
    // parked on an older message INSIDE the loaded page sending into a
    // transcript that never moved: the optimistic bubble landed below the fold
    // and only a manual scroll revealed it.
    scrollController.jumpToBottom();

    // A pasted wall of text does not ride the message: past the threshold it
    // becomes a workspace file and the send carries the same `attached_file`
    // reference the workspace panel's "Add to Chat" produces, which the agent
    // reads with its own tools instead of the model swallowing it whole. Below
    // the threshold, or if the write fails, the text is sent exactly as typed
    // (`lib/composerSpillSend` fails open on purpose). `null` = a spill is
    // already in flight; this send is the duplicate the gate exists to drop.
    // This component IS the execution surface (a spill runs from its own
    // composer), so the reference lands here — the answer
    // `pickAddToChatTarget` gives for a writable execution session. A
    // read-only session has no composer to attach to and no send to make.
    const spill = await spillComposerText(
      content,
      currentSessionId && !readOnlySession
        ? { surface: "exec", agentId: selectedAgentId, sessionId: currentSessionId }
        : null,
    );
    if (!spill) return;

    void sendMessage(
      spill.text,
      selectedAgentId,
      skillName,
      attachedItems.length > 0 ? attachedItems : undefined,
      interrupt ? { interrupt: true } : undefined,
    );
  };

  // Stop button: stops, and nothing else. Sending is `handleSend` — while a
  // turn runs, Enter and the composer button send with `interrupt` instead of
  // parking the draft in a local queue (the queue is gone: it only delayed
  // delivery by one click).
  const handleStop = () => {
    if (!selectedAgentId) return;
    sendStop(selectedAgentId);
  };

  // Continue button (iterationLimit / loopDetected pause): jump to
  // bottom first if scrolled up so the resumed response lands in
  // view.  Same code path as the down-arrow button — state machine
  // goes through "jumping" while ensureLatestInCache runs, blocking
  // the pagination timer from racing with the jump.
  const handleContinue = useCallback(async () => {
    if (!selectedAgentId) return;
    if (currentSessionId) {
      const ss = useChatStore.getState().getSessionState(selectedAgentId, currentSessionId);
      if (ss.messageOffset > 0) {
        await scrollController.jumpToBottom();
      }
    }
    continueExecution(selectedAgentId);
  }, [selectedAgentId, currentSessionId, continueExecution, scrollController]);

  // Create a new execution session — the same action as the session tab
  // bar's `+`: one store action for the bind + the surface flip.
  const handleCreateSession = useCallback(() => {
    if (!selectedAgentId) return;
    useAgentStore.getState().createChatBoundSession(selectedAgentId);
  }, [selectedAgentId]);

  // File upload handler: opens the dialog and dispatches to the shared
  // upload pipeline. The pipeline handles both documents and images and
  // emits a single `pendingAttachedItems` entry.
  // ADR-046: single upload entry-point for documents AND images. The
  // runtime decodes the format string and persists the blob; the desktop
  // wraps the response into a `FileUploadItem` / `ImageUploadItem`
  // metadata envelope to attach to the next user message. For images we
  // gate the upload on the current model supporting image input — if not,
  // we surface the "switch to a vision-capable model" dialog before
  // committing to a useless upload.
  const handleFileUpload = async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({
      title: "Select a file to attach",
      filters: [
        {
          name: "Common files",
          extensions: ["pdf", "docx", "pptx", "xlsx", "png", "jpg", "jpeg", "gif", "webp", "md", "txt"],
        },
        { name: "All files", extensions: ["*"] },
      ],
      multiple: false,
    });

    if (!selected) return;
    const filePath = selected as string;
    if (!filePath) return;

    // Image-only: gate on multimodal capability. Documents are unaffected —
    // they are surfaced as references regardless of model vision support.
    const filename = filePath.replace(/^.*[\\/]/, "");
    const ext = filename.split(".").pop()?.toLowerCase() ?? "";
    if (["png", "jpg", "jpeg", "gif", "webp"].includes(ext)) {
      const currentEntry = availableModels.find(
        (m) => m.name === currentModel && m.provider === currentProvider,
      );
      const supportsImage = currentEntry?.input_modalities?.includes("image");
      if (!supportsImage) {
        const imageModels = availableModels.filter((m) =>
          m.input_modalities?.includes("image"),
        );
        if (imageModels.length === 0) {
          log.warn(
            "[ChatPanel] No image-capable models available — skipping upload",
          );
          return;
        }
        session.setImageCapableModels(imageModels);
        session.setShowImageUnsupportedDialog(true);
        return;
      }
    }

    await uploadFileAtPath(filePath);
  };

  // Shared upload pipeline. The runtime accepts documents, images AND
  // plain-text / source files via the same `upload_file` command — the
  // blob store collapses unknown extensions to `.bin` on disk and the
  // `doc_reader` tool falls back to UTF-8 text extraction, so any file
  // type is a valid attachment. This wrapper only adds a single
  // `pendingAttachedItems` entry and dispatches based on file extension.
  const uploadFileAtPath = async (filePath: string) => {
    const filename = filePath.replace(/^.*[\\/]/, "");
    const ext = filename.split(".").pop()?.toLowerCase() ?? "";
    if (!filePath) return;

    // Unique per-call: `Date.now()` alone collided when N uploads fired
    // within the same ms (multi-file paste / concurrent paperclip
    // clicks). The module-scoped `pendingAttachmentSeq` counter breaks
    // ties. See declaration above.
    const tempId = `att-${Date.now()}-${++pendingAttachmentSeq}`;
    const format = ext;
    const isImage = ["png", "jpg", "jpeg", "gif", "webp"].includes(ext);

    // Pre-flight size check — the runtime enforces the ceiling and reports it
    // (`get_upload_limit_bytes`, ADR-122 D6). Without this check a 2 GB file
    // would spend its whole upload before being refused at `complete`. Bail
    // early with a friendly toast instead.
    // The size read here also becomes the chip's denominator, so it is hoisted
    // out of the `try`.
    let fileSize: number | undefined;
    try {
      const size = await invoke<number>("get_file_size", { filePath });
      fileSize = size;
      const limit = await uploadLimitBytes();
      if (limit !== undefined && size > limit) {
        addToast({
          type: "warning",
          message: t("chatPanel.uploadTooLarge", {
            filename,
            size: formatBytes(size),
            limit: formatBytes(limit),
          }) ?? `File "${filename}" is ${formatBytes(size)}, exceeds ${formatBytes(limit)} limit`,
        });
        return;
      }
    } catch (err) {
      // `get_file_size` failure is non-fatal: the runtime's own
      // existence check (`Path::exists`) will produce a clean error
      // if the file is genuinely missing. We only short-circuit on
      // the size cap above; the existence + read errors flow through
      // the regular `upload_file` error path below.
      log.debug("[ChatPanel] get_file_size pre-check failed", err);
    }

    // Prerequisites — emit error chip and bail before invoking the backend.
    if (!currentSessionId) {
      session.setPendingAttachedItems(prev => [...prev, {
        tempId,
        status: "error",
        errorMessage: "No active session",
      }]);
      return;
    }
    if (!selectedAgentId) {
      session.setPendingAttachedItems(prev => [...prev, {
        tempId,
        status: "error",
        errorMessage: "No agent selected",
      }]);
      return;
    }

    // Add pending chip with uploading status. `localUrl` stays undefined for
    // documents; for images the renderer reads from the original file path
    // via the asset protocol while the upload is in flight.
    const localUrl = isImage ? convertFileSrc(filePath) : undefined;
    // Names the transfer for `cancel_upload`. Minted here, not by the server:
    // the chunk route's id only exists after the create call, and the user can
    // hit X before that.
    const uploadToken = crypto.randomUUID();
    session.setPendingAttachedItems(prev => [...prev, {
      tempId,
      status: "uploading",
      localUrl,
      filename,
      sizeBytes: fileSize,
      uploadToken,
    }]);

    try {
      // ADR-046: image width/height are pre-measured by the desktop via
      // `new Image()` and sent as multipart fields. Documents omit them.
      let width: number | undefined;
      let height: number | undefined;
      if (isImage && localUrl) {
        const dims = await measureImage(localUrl);
        width = dims.width;
        height = dims.height;
      }

      // Accepted-byte counts come back on the same `Channel<u64>` contract
      // `download_attachment` uses, so one chip renders either direction.
      const progress = new Channel<number>();
      progress.onmessage = (sent) => {
        session.setPendingAttachedItems(prev => prev.map((p) =>
          p.tempId === tempId ? { ...p, sentBytes: sent } : p
        ));
      };

      const result = await invoke<{
        documentId: string;
        filename: string;
        format: string;
        sizeBytes: number;
        width?: number;
        height?: number;
      }>("upload_file", {
        agentId: selectedAgentId,
        sessionId: currentSessionId,
        filePath,
        format,
        width,
        height,
        uploadToken,
        onProgress: progress,
      });

      const item: AttachedItem = isImage
        ? {
            type: "image_upload",
            documentId: result.documentId,
            filename: result.filename,
            format: result.format,
            sizeBytes: result.sizeBytes,
            ...(width !== undefined ? { width } : {}),
            ...(height !== undefined ? { height } : {}),
          }
        : {
            type: "file_upload",
            documentId: result.documentId,
            filename: result.filename,
            format: result.format,
            sizeBytes: result.sizeBytes,
          };

      session.setPendingAttachedItems(prev => prev.map((p) =>
        p.tempId === tempId ? { ...p, status: "success", item } : p
      ));
    } catch (err) {
      const msg = err instanceof Error ? err.message : typeof err === "string" ? err : "Upload failed";
      log.error("[ChatPanel] Attachment upload failed:", err);
      // For size-cap rejections, surface a dedicated warning toast —
      // the inline chip alone was easy to miss when the user
      // dropped several large files in a row, and the raw
      // `upload too large: ... bytes (limit 52428800)` text was
      // not user-friendly.
      if (/\bupload too large\b/i.test(msg) || /\b413\b/.test(msg)) {
        const limit = await uploadLimitBytes();
        addToast({
          type: "warning",
          message: limit === undefined
            ? `"${filename}" exceeds the attachment size limit`
            : t("chatPanel.uploadTooLarge", { filename, limit: formatBytes(limit) })
              ?? `"${filename}" exceeds the ${formatBytes(limit)} attachment limit`,
        });
      }
      session.setPendingAttachedItems(prev => prev.map((p) =>
        p.tempId === tempId ? { ...p, status: "error", errorMessage: msg } : p
      ));
    }
  };

  // Remove a pending attachment chip. While its upload is still running the X
  // means "stop", not "hide": the invoke is already on the wire, so the chip
  // goes away at once and the backend is told to drop it at the next chunk.
  const handleRemovePending = (tempId: string) => {
    const target = session.pendingAttachedItems.find((p) => p.tempId === tempId);
    if (target?.status === "uploading" && target.uploadToken) {
      void invoke("cancel_upload", { uploadToken: target.uploadToken });
    }
    session.setPendingAttachedItems(prev => prev.filter((p) => p.tempId !== tempId));
  };

  // Keep the latest upload function in a ref so the long-lived
  // `desktop://file-drop` listener (set up in `useEffect` once on mount)
  // always dispatches to the current closure — without forcing the
  // listener to be torn down + re-installed on every render.
  uploadFileAtPathRef.current = uploadFileAtPath;

  // Disabled-flag for the chat input — mirrors the same condition used
  // by the JSX below. Pulled out so both the input and the right-click
  // context-menu items can read it without re-deriving.
  //
  // Uses `effectiveConnection` (the watchdog's 6-state summary) instead
  // of the raw `mqttConnected` boolean: the watchdog now flips
  // `effectiveConnection` back to "connected" within ~5s of the Rust
  // eventloop reporting connected, even if the `mqtt-status` event was
  // missed (wake-recovery webview reload, listener registration race).
  // The previous `!mqttConnected` check stayed false forever in that
  // case, locking the input box.
  //
  // Single-authority gating: the MQTT verdict ALONE decides. The old
  // `gatewayStatus !== "connected"` clause was removed — the HTTP probe
  // is display-side, and a superseded probe's late failure kept the box
  // disabled after MQTT had already healed (2026-09-22 incident).
  const inputDisabled = effectiveConnection !== "connected";

  // The Send/Stop decision is a pure function with its own tests
  // (`composerButton.test.ts`); the JSX below only renders its answer, so the
  // icon, the click, the tooltip and the aria-label cannot drift apart.
  const composer = composerButtonState({
    sending,
    hasDraft,
    hasUploading,
    readOnly: readOnlySession,
    connected: !inputDisabled,
  });

  // ── Cross-platform paste handling ──────────────────────────────────
  // Three entry points — keyboard (Ctrl+V / ⌘+V), context-menu "Paste",
  // and OS-level file drop — all funnel through `uploadFileAtPath` so
  // the UX is identical to the paperclip button.
  //
  // Clipboard classification lives in `pasteDetect.ts` (shared with the
  // Chat composer); its rationale for trusting only the Rust clipboard
  // reader over text-shape heuristics is documented there.

  /**
   * Insert `text` at the textarea's current caret / selection range.
   * Used by `handlePaste` and the context-menu "Paste" item — extracted
   * so the (caret-aware) insertion logic is defined exactly once.
   */
  const insertTextAtCaret = useCallback(
    (text: string) => {
      const ta = textareaRef.current;
      // `setInputValue` is a plain setter, not an updater; we read the
      // current value straight from the textarea (or the store) and
      // hand back the full next string.
      const currentValue = ta?.value ?? session.inputValue;
      if (!ta) {
        // No focused textarea — append to the end of the input value.
        session.setInputValue(currentValue + text);
        return;
      }
      const { selectionStart, selectionEnd } = ta;
      const start = selectionStart ?? currentValue.length;
      const end = selectionEnd ?? currentValue.length;
      const next = currentValue.slice(0, start) + text + currentValue.slice(end);
      session.setInputValue(next);
      const caret = start + text.length;
      requestAnimationFrame(() => {
        ta.focus();
        ta.setSelectionRange(caret, caret);
      });
    },
    [session],
  );

  /**
   * Paste handler — classification lives in `pasteDetect.ts` (shared
   * with the Chat composer); this is the exec-session consumer: files
   * upload through `uploadFileAtPath`, images bridge through the Rust
   * temp-file writer into the same pipeline, text inserts at the caret.
   */
  const handlePaste = useCallback(async (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const cd = e.clipboardData;
    if (!cd) return;

    // ALWAYS preventDefault — every branch below handles insertion itself,
    // so the browser's default paste must NOT run. Leaving it enabled
    // (as the original "let default paste happen" comment suggested) is
    // exactly how the double-paste bug surfaces: in some Tauri WebView
    // paths the browser's native paste fires alongside our manual
    // `insertTextAtCaret`, producing the clipboard text twice.
    e.preventDefault();

    // Detection (OS files / text / screenshot image / name-only files)
    // lives in `pasteDetect.ts`, shared with the Chat composer.
    const outcome = await detectPaste(cd);
    switch (outcome.kind) {
      case "files":
        for (const p of outcome.paths) void uploadFileAtPath(p);
        return;
      case "text":
        insertTextAtCaret(outcome.text);
        return;
      case "image":
        // Bridge to the existing path-based upload pipeline: hand the
        // bytes to the Rust temp-file writer, then feed the returned
        // path into the same `uploadFileAtPath` the paperclip uses.
        // The pipeline handles size cap, image dimension probing, and
        // the pending → done chip transition — see `uploadFileAtPath`.
        //
        // Transport is base64, NOT `Array.from(bytes)`: a JSON number
        // array costs ~4 text bytes + one boxed JS value per image byte,
        // so a 4K screenshot would stall the WebView main thread.
        // `readAsDataURL` is native, handles any size, and avoids the
        // `btoa(String.fromCharCode(...))` chunking trap entirely.
        try {
          const path = await invoke<string>("save_clipboard_blob", {
            dataBase64: await blobToBase64(outcome.blob),
            extension: outcome.extension,
          });
          void uploadFileAtPath(path);
        } catch (err) {
          // Failure here is rare (disk full, perms on temp dir) — fall
          // through to the silent no-op so the user can try a different
          // paste method. Surface to the debug log so the issue isn't
          // invisible.
          log.error("[ChatPanel] save_clipboard_blob failed", err);
        }
        return;
      case "fileNames":
        // Name-only Files (no OS path, unreadable) — insert the names so
        // the user sees *something* happen.
        insertTextAtCaret(outcome.names.join("\n"));
        return;
      case "nothing":
        // The clipboard held neither paths nor files nor text nor an
        // image — we already called preventDefault above, so nothing
        // pastes. The silent no-op is intentional (and matches the
        // original comment about "user sees *some* response" — the
        // previous default-paste fallback was the source of the
        // double-paste bug).
        return;
    }
  }, [insertTextAtCaret, uploadFileAtPath]);

  /**
   * Workspace panel → composer bridge (see `lib/chatComposerBridge.ts`).
   *
   * The preview on the right fires this when the user sends a cursor
   * coordinate, a cropped region of an image or a PDF page, or a whole PDF.
   * Text lands at the caret, exactly like a paste; a file takes the SAME route
   * as a clipboard screenshot — `save_clipboard_blob` writes the bytes to a
   * temp file, and the existing path-based pipeline uploads it — because this
   * composer's upload path is filesystem-based. The `File` is turned back into
   * base64 here rather than serialised across the IPC as a byte array, for the
   * reason spelled out in `handlePaste`.
   *
   * The temp file's extension comes from the file's own NAME, not its MIME:
   * the runtime classifies an attachment by extension, and a document sent
   * from the PDF viewer has to arrive as a document.
   */
  useChatComposerBridge((request) => {
    if (request.kind === "text") {
      insertTextAtCaret(request.text);
      return;
    }
    void (async () => {
      try {
        const path = await invoke<string>("save_clipboard_blob", {
          dataBase64: await blobToBase64(request.file),
          extension: extensionForFile(request.file),
        });
        void uploadFileAtPath(path);
      } catch (err) {
        log.error("[ChatPanel] workspace file bridge failed", err);
        addToast({
          type: "error",
          message:
            request.kind === "file"
              ? t("documentChip.uploadFailed")
              : t("fileEditor.imageViewer.captureFailed"),
        });
      }
    })();
  });

  /**
   * Right-click handler — always opens our custom context menu because
   * Tauri WebViews do NOT render the browser's native textarea context
   * menu. Without this, the user gets no right-click UX at all.
   *
   * `preventDefault` is required to suppress the WebView's built-in
   * (mostly empty) default menu — see `useContextMenu.ts` docs.
   */
  const handleTextareaContextMenu = useCallback(
    (e: React.MouseEvent<HTMLTextAreaElement>) => {
      e.preventDefault();
      textareaMenu.openAt(e);
    },
    [textareaMenu],
  );

  // Context-menu items, memoised so menu re-renders only when the
  // disabled state changes (i.e. when there's text to paste, or not).
  //
  // MUST be declared before any early-return (e.g. the "no agents" empty
  // state below) — React's rules of hooks require hooks to be called in
  // the same order every render. An early return that skips this useMemo
  // produces "Rendered more hooks than during the previous render".
  //
  // Defined AFTER `handlePaste` and `handleFileUpload` (which it
  // references) and AFTER `inputDisabled` (declared near the upload
  // pipeline above) so all closure dependencies are in scope. Its hook
  // position — directly above the early-return — is what matters.
  const textareaMenuItems = useMemo(
    () => [
      {
        key: "paste",
        label: t("common.paste") ?? "Paste",
        icon: <Clipboard className="h-3.5 w-3.5" />,
        // ADR-076: pasting into a session we only view is session-write input.
        disabled: inputDisabled || readOnlySession,
        onClick: async () => {
          const ta = textareaRef.current;
          if (!ta) return;
          ta.focus();
          // Read whatever plain text the OS clipboard currently holds.
          // A file-only clipboard (Explorer CF_HDROP) carries NO text
          // format, so `readText()` returns "" or rejects (WebView2
          // non-secure context) — both fine: we hand the synthetic
          // event to `handlePaste`, which ALWAYS defers file detection
          // to the Rust `get_clipboard_file_paths` command and uploads
          // any real files it finds, exactly like Ctrl+V.
          let text = "";
          try {
            text = (await navigator.clipboard.readText()) ?? "";
          } catch (err) {
            log.debug(
              "[ChatPanel] clipboard.readText failed (file-only clipboard?) — deferring to native paths",
              err,
            );
          }
          const synthetic = {
            clipboardData: {
              getData: (type: string) =>
                type === "text/plain" || type === "text" || type === "text/uri-list"
                  ? text
                  : "",
              // No File objects available outside a real paste event.
              files: [] as unknown as FileList,
            },
            currentTarget: ta,
            preventDefault: () => {},
          } as unknown as React.ClipboardEvent<HTMLTextAreaElement>;
          // handlePaste is async (it invokes the Rust fallback to read
          // native clipboard file paths). Fire-and-forget is fine —
          // the upload pipeline is itself async.
          void handlePaste(synthetic);
        },
      },
      {
        key: "upload",
        label: t("common.uploadFile") ?? "Upload File",
        icon: <Upload className="h-3.5 w-3.5" />,
        disabled: inputDisabled || readOnlySession,
        onClick: () => handleFileUpload(),
      },
    ],
    [t, inputDisabled, readOnlySession, handlePaste, handleFileUpload],
  );

  // ADR-045: cancel an in-flight tool execution by tool_call_id.
  // The selected agent's active session is cancelled; we don't need toolCallId
  // here because the wire message already carries it.
  const handleToolCancel = useCallback(
    (toolCallId: string) => {
      if (!currentSessionId || !selectedAgentId) {
        console.warn('[ChatPanel] handleToolCancel: missing agent/session', {
          currentSessionId,
          selectedAgentId,
        });
        return;
      }
      useChatStore.getState().cancelTool(selectedAgentId, currentSessionId, toolCallId);
    },
    [currentSessionId, selectedAgentId],
  );

  // ADR-045: per-tool heartbeat state derived from session.
  // We subscribe to the session's toolProgress map and re-render only when
  // its identity changes (i.e. when a new tool starts OR the map gains a key).
  // The high-frequency heartbeat updates within an existing entry do NOT
  // re-render this component — only ExploreBlock re-renders for those,
  // because ExploreBlock subscribes directly via props.
  const toolProgressByToolCallId = useChatStore((s) => {
    if (!selectedAgentId || !currentSessionId) return undefined;
    return s.agentStates[selectedAgentId]?.sessionStates[currentSessionId]?.toolProgress;
  });

  // Tool approval: send decision over the authenticated HTTP API, then clear
  // inline state.
  //
  // ADR-076 §决策 4: this used to publish `approval_decision` straight to the
  // broker, where any client could have sent `{approved: true}` into someone
  // else's session — i.e. arbitrary command execution. The Runtime now
  // verifies the caller owns the session before acting.
  // Stable identity: transcript rows memoize on this callback (AGENTS.md).
  const handleToolApprove = useCallback(async (action: "allow" | "deny", approval: ToolApprovalNeededEvent) => {
    // ADR-073: the approval event carries no `agent_id` — identity is the
    // instance key from the connection context (`selectedAgentId`).
    const instanceId = String(selectedAgentId ?? "");
    const requestId = String(approval.request_id ?? "");
    const sessionId = approval.session_id;
    try {
      if (sessionId) {
        await sessionControl.sendApproval(instanceId, sessionId, {
          request_id: requestId,
          approved: action === "allow",
          allow_all_session: false,
          reason: "",
        });
      }
    } catch (err) {
      log.error("[ChatPanel] Failed to send approval:", err);
    }
    // Clear the specific approval from the pending map by tool_call_id
    if (selectedAgentId && approval.tool_call_id) {
      resolveApprovalByToolCallId(selectedAgentId, approval.tool_call_id);
    } else {
      resolveApproval(selectedAgentId ?? "");
    }
  }, [selectedAgentId]);

  // Ask question answer: send over the authenticated HTTP API, then clear the
  // answered question from the queue.
  // ADR-076 §决策 4: was MQTT `question_answer`.
  const handleQuestionAnswer = async (requestId: string, answer: string) => {
    if (!selectedAgentId) return;
    const instanceId = String(selectedAgentId);
    const sessionId = selectedAgentId ? useChatStore.getState().getActiveSessionId(selectedAgentId) : null;
    try {
      if (sessionId) {
        await sessionControl.sendAnswer(instanceId, sessionId, { request_id: requestId, answer });
      }
    } catch (err) {
      log.error("[ChatPanel] Failed to send question answer:", err);
    }
    // Clear the answered question from the queue by requestId
    useChatStore.getState().resolveQuestion(selectedAgentId, requestId);
  };

  // ── Empty state: no agents at all ──
  // Renders inside the same chat-panel-shaped shell as the live view
  // (CHAT_PANEL_SHELL_CN) so the surface stays opaque from first paint
  // through to session hydration — see comment on the constant above.
  if (Object.keys(useAgentStore.getState().agents).length === 0) {
    return (
      <div className={shellCn}>
        <div className="flex flex-1 items-center justify-center">
          <div className="text-center">
            <Bot className="mx-auto h-12 w-12 text-text-secondary " />
            <p className="mt-3 text-sm text-text-tertiary ">No bots available</p>
          </div>
        </div>
      </div>
    );
  }

  // ── No agent selected ──
  if (!selectedAgent) {
    return (
      <div className={shellCn}>
        <div className="flex flex-1 items-center justify-center">
          <div className="text-center">
            <Bot className="mx-auto h-12 w-12 text-text-secondary " />
            <p className="mt-3 text-sm text-text-tertiary ">Select a bot to start chatting</p>
            <p className="mt-1 text-xs text-text-tertiary ">or install a new bot from the sidebar</p>
          </div>
        </div>
      </div>
    );
  }

  // ── Agent not running ──
  // Auto-sleep was retired in Sept 2026 — this branch only renders
  // when the agent has been stopped (or never started). The Start
  // button here is the user-visible recovery path.
  // Uses the chat-panel-shaped shell (see CHAT_PANEL_SHELL_CN) so the
  // surface stays opaque while stopped and the transition into the live
  // chat view is seamless — the previous flat /items-center/ div left a
  // transparent gap when the user clicked Start and the live shell
  // mounted, causing a one-frame flash.
  if (!selectedAgent.alive) {
    return (
      <div className={shellCn}>
        <div className="flex flex-1 items-center justify-center">
          <div className="text-center">
            <Tooltip content={t("chatPanel.startAgent")} variant="plain">
              <button
                disabled={isStarting}
                onClick={async () => {
                  // ADR-073: start is instance-scoped — use the instance key,
                  // not the package `agent_id` (ambiguous in multi-instance).
                  if (!selectedAgentId) return;
                  // tryStartAgent is the dedup gate: a second click inside the
                  // 1-3s MQTT-online window returns false silently instead of
                  // hitting the backend "already running" branch. The full
                  // orchestrator runs inside the in-flight window so the
                  // spinner stays on through session init.
                  try {
                    await useAgentStore.getState().tryStartAgent(selectedAgentId, {
                      run: (id) => startAgentAndSyncUI(id),
                    });
                  } catch (e) {
                    // Start failure must surface to the user, not leak as an
                    // unhandled rejection (2026-09-14: waitForAgentReady
                    // raced the async /start and the rejection was swallowed).
                    addToast({
                      type: "error",
                      message:
                        typeof e === "string"
                          ? e
                          : e instanceof Error
                            ? e.message
                            : String(e),
                    });
                  }
                }}
                className={cn(
                  "mx-auto flex h-20 w-20 items-center justify-center rounded-full btn-solid",
                  isStarting && "cursor-wait opacity-70",
                )}
              >
                {isStarting ? (
                  <span
                    aria-label={t("chatPanel.startAgent")}
                    className="h-8 w-8 animate-spin rounded-full border-2 border-current border-t-transparent"
                  />
                ) : (
                  <Play className="h-8 w-8" />
                )}
              </button>
            </Tooltip>
            <p className="mt-3 text-xs text-text-tertiary ">{t("chatPanel.agentStopped", { name: agentName ?? "" })}</p>
          </div>
        </div>
      </div>
    );
  }

  // ── Initializing session ──
  // Bug B v3 fix: the previous "agent not yet ready" gate (rendering
  // a "starting agent" spinner when `running && !ready`) has been
  // removed. The retired `meta.ready` flag (ADR-085: replaced by
  // `meta.lifecycle`) was pushed via MQTT retained and arrived
  // asynchronously to Runtime HTTP readiness — gating the chat view on
  // it caused the right pane to flash "starting…" for 2-3 seconds on
  // every agent switch, with no progress signal. Now:
  //   1. `selectAgent` (agentStore) gates only on `alive` — the
  //      session fetchers ride out the boot window via `with503Retry`
  //      and the Runtime's D4 gate (503 `session_not_ready` until the
  //      startup scan lands) keeps the answers honest, so no store-side
  //      lifecycle check is needed here.
  //   2. Every fetcher underneath the chat view (latest-session,
  //      loadSession, memory, workspace list, file tree, …) now
  //      routes through `with503Retry`, so a transient 503 during
  //      the boot window recovers transparently.
  //   3. The remaining "no session" gate below correctly shows a
  //      spinner only when the session is genuinely not yet open —
  //      not conflated with Runtime boot state.
  //
  // The window between MQTT pushing `running` → true and `startAgentAndSyncUI`
  // finishing its atomic initSessionForAgent chain (fetchLatestSession +
  // fetchSessions + openSession (ADR-038: was `activateSession`, now
  // `chatStore.openSession` which fires MQTT `open_session` + HTTP reload)
  // + loadSession + ensureLatestInCache).
  // During this brief window activeSessionId is still null, so without this
  // gate the chat view would mount with no session and surface the
  // "Start a conversation" placeholder for a few hundred ms — a misleading
  // "blank session" bug.  Showing a spinner here keeps the contract honest:
  // when the chat view finally mounts, the session is fully bootstrapped.
  if (!currentSessionId) {
    return (
      <div className={shellCn}>
        <div className="flex flex-1 items-center justify-center">
          <div className="text-center">
            <div className="mx-auto h-8 w-8 animate-spin rounded-full border-2 border-border-strong border-t-zinc-600 dark:border-t-zinc-300" />
            <p className="mt-3 text-xs text-text-tertiary ">Loading session...</p>
          </div>
        </div>
      </div>
    );
  }

  // ── Chat view ──
  // NOTE: `inputDisabled` is defined higher up (above the "no agents"
  // early-return below) so hook ordering stays stable when the agents
  // map transitions between empty and non-empty across renders. The
  // definition mirrors ADR-036 (Gateway HTTP health AND MQTT realtime
  // liveness).

  return (
    <>
      <div className={shellCn}>
        {/* LLM config warning */}
        {llmAvailability === "missing" && (
          // A warning with no way out is just noise: the whole strip opens
          // Settings → Providers, the one place this can be fixed.
          <button
            type="button"
            onClick={() => useLayoutStore.getState().requestSettingsTab("providers")}
            className="flex w-full items-center gap-2 border-b border-warning-border bg-warning-surface px-4 py-2 rounded-t-xl text-left"
            data-testid="llm-availability-missing"
          >
            <AlertTriangle className="h-4 w-4 shrink-0 text-warning" />
            {/* `role="alert"` rides the TEXT, not the button: turning the
                strip into a control must not cost the announcement. */}
            <span role="alert" className="text-xs text-warning-quiet">
              {t("chatPanel.llmNotConfigured")}
            </span>
            <ChevronRight size={14} className="ml-auto shrink-0 text-warning" />
          </button>
        )}
        {llmAvailability === "loading" && (
          <PlaceholderBar text={t("chatPanel.llmSyncing")} />
        )}
        {/* ADR-015: Session tab bar — skipped when embedded: AgentPage
            renders the unified strip (pinned chat tab + exec tabs) above. */}
        {selectedAgentId && !embedded && <SessionTabBar agentId={selectedAgentId} />}
        {/* ADR-135 D12 U5/U6: secondary capsules (not in openSessionIds). */}
        {selectedAgentId && !embedded && <DelegationCapsuleBar agentId={selectedAgentId} />}
        {/* Messages area with drawer overlay */}
        <div
          className="relative flex flex-1 flex-col overflow-hidden"
          onWheel={(e) => {
            // Any wheel over the message area means the user is driving (or
            // about to drive) the viewport, so whatever is on screen is now a
            // reading position worth persisting — and a still-pending
            // init-scroll retry must stop fighting them for it.  See
            // ScrollController.noteViewportInteraction.
            scrollController.noteViewportInteraction();
            // The jump-to-top / jump-to-bottom buttons live as siblings of
            // the scroll container inside this `overflow-hidden` wrapper
            // (see JSX below), so the browser's scrollable-ancestor lookup
            // for a wheel event hitting a button walks up the chain,
            // finds no `overflow-y-auto` ancestor (overflow:hidden doesn't
            // count), and falls through to the body — the messages
            // container never receives the wheel.  This is invisible most
            // of the time because the buttons are tiny, but right after
            // clicking jump-to-top the cursor is still over the button
            // (and the button stays mounted for one rAF while isNearTop
            // catches up) so the user immediately wheels to scroll back
            // down and the wheel appears dead.  Forward wheel events that
            // hit a button to the scroll container; leave all other wheel
            // events alone so native scrolling inside the container works
            // exactly as before.
            if (!(e.target as HTMLElement).closest("button")) return;
            const container = messagesContainerRef.current;
            if (!container) return;
            container.scrollTop += e.deltaY;
            e.preventDefault();
          }}
        >
          {/* Scroll-edge shadow — fades in when the messages area is scrolled
              away from the top (chatScrolledFromTop). Sits above the scroll
              container but below the jump-to-top button (same z-10, earlier in
              DOM). pointer-events-none so it never blocks selection or wheel
              scrolling. */}
          {selectedAgentId && subagentReadonly && (
            <div className="absolute inset-0 z-20">
              {/* `hideChrome`: DelegationCapsuleBar above owns the chrome
                  (Execute → Worker). Chat → Execute jumps to this primary
                  Session tab instead of a RO overlay. */}
              <ChildSessionView agentId={selectedAgentId} hideChrome />
            </div>
          )}
          {/* ADR-135 D12 U4: keep projected cards above the capsule overlay
              so Allow/Deny / AskQuestion stay clickable while the child is open. */}
          {subagentReadonly && (projectedApprovals.length > 0 || pendingQuestions.length > 0) && (
            <div
              className="absolute inset-x-0 bottom-0 z-30 space-y-2 border-t border-warning-border/30 bg-bg/95 px-4 py-3 backdrop-blur-sm"
              data-testid="subagent-projected-cards"
            >
              {projectedApprovals.map((approval) => (
                <div
                  key={approval.request_id}
                  className="rounded-lg border border-warning-border/40 bg-warning-surface/40 px-3 py-2"
                  data-testid="subagent-projected-approvals"
                >
                  <div className="mb-1 text-10 font-medium uppercase tracking-wide text-warning-quiet">
                    Subagent tool approval
                  </div>
                  <div className="text-sm text-fg">
                    <span className="font-medium">{approval.tool_name}</span>
                    {approval.shell_command?.preview || approval.params_summary ? (
                      <span className="ml-2 text-fg-quiet">
                        {approval.shell_command?.preview || approval.params_summary}
                      </span>
                    ) : null}
                  </div>
                  <div className="mt-2 flex gap-2">
                    <button
                      type="button"
                      className="rounded bg-danger/15 px-2.5 py-1 text-xs text-danger hover:bg-danger/25"
                      onClick={() => void handleToolApprove("deny", approval)}
                    >
                      Deny
                    </button>
                    <button
                      type="button"
                      className="rounded bg-accent/15 px-2.5 py-1 text-xs text-accent hover:bg-accent/25"
                      onClick={() => void handleToolApprove("allow", approval)}
                    >
                      Allow
                    </button>
                  </div>
                </div>
              ))}
              {pendingQuestions.length > 0 && (
                <div className="space-y-1">
                  <AskQuestionCard
                    key={pendingQuestions[currentQuestionIndex]?.request_id}
                    event={pendingQuestions[currentQuestionIndex]}
                    agentId={selectedAgentId ?? ""}
                    sessionId={currentSessionId}
                    onAnswer={handleQuestionAnswer}
                  />
                </div>
              )}
            </div>
          )}
          {chatScrolledFromTop && !subagentReadonly && <ScrollEdgeShadow />}
          {/* ADR-135: parent transcript hidden under read-only child overlay. */}
          <OverlayScrollbar
            containerClassName={subagentReadonly ? "invisible pointer-events-none" : undefined}
            viewportRef={messagesContainerRef}
            // The turn rail IS the transcript's position indicator now; the
            // floating thumb would paint a second one on the same edge.
            showThumb={false}
            onViewportPointerDown={() => {
              scrollController.noteViewportInteraction();
              setPinnedTurnIndex(null);
            }}
            onViewportWheel={(event) => {
              setPinnedTurnIndex(null);
              // A wheel-up is an explicit "leave the tail" — the only release
              // a distance test cannot express (see noteWheelUp).
              scrollController.noteWheelUp(event.deltaY);
            }}
            onViewportScroll={() => {
                              setChatScrolledFromTop((messagesContainerRef.current?.scrollTop ?? 0) > SCROLL_EDGE_SHADOW_THRESHOLD_PX);
                              lastScrollTopRef.current = (messagesContainerRef.current?.scrollTop ?? 0);
                              lastScrollHeightRef.current = (messagesContainerRef.current?.scrollHeight ?? 0);
                              lastClientHeightRef.current = (messagesContainerRef.current?.clientHeight ?? 0);
                              const anchor = vmlRef.current?.getScrollAnchor();
                              if (anchor) {
                                lastFirstVisibleBlockIdRef.current = anchor.blockId;
                                lastBlockOffsetRef.current = anchor.offsetWithinBlock;
                                lastFirstVisibleMsgIdxRef.current = absoluteMessageIndexAt(
                                  adapter.blocks,
                                  anchor.index,
                                  adapter.messageOffset,
                                );
                              }
                              lastMessageOffsetRef.current = adapter.messageOffset;
                              // A click's pin is released the moment its
                              // flight is over (rows arrived and scrolled to):
                              // from here on the measurement is the truth about
                              // where the reader is, and the mark follows it.
                              const pinReleased =
                                pinnedTurnIndexRef.current !== null && !turnFlightRef.current;
                              if (pinReleased) setPinnedTurnIndex(null);
                              // The rail is drawn from the SCROLL POSITION, so
                              // it is measured here, on every scroll, and never
                              // animated — see `measureRail`.
                              const measured = measureRail();
                              if (measured !== null) {
                                setActiveTurnIndex((prev) =>
                                  prev === measured.mark ? prev : measured.mark,
                                );
                                // A click's pin owns the mark until the reader
                                // takes over; the strip then sits at rest under it
                                // (the window was re-centred, nothing is in
                                // flight).
                                railRef.current?.setOffsetPx(
                                  pinReleased || pinnedTurnIndexRef.current === null
                                    ? measured.offsetPx
                                    : 0,
                                );
                              }
                              scrollController.handleScroll();
                            }}
            className={`relative h-full px-4 py-3 select-text cursor-text ${TRANSCRIPT_VIEWPORT_ANCHOR_CLASS}`}
            role="log"
            aria-label={t("chatPanel.ariaLabelChatMessages")}
          >
            {/* VirtualMessageList — owns useVirtualizer and handles all virtual
                scrolling rendering. Scroll behavior is owned by useScrollController.
                key={currentScrollKey} forces React to unmount/remount the entire
                component on session/agent switch.  This creates a fresh Virtualizer
                instance with scrollOffset=0, eliminating the white-screen bug where
                the old instance's scrollOffset (e.g. 5000px from a long session)
                exceeds the new session's totalSize (e.g. 800px), causing
                getVirtualItems() to return an empty array. */}
            <VirtualMessageList
              key={currentScrollKey ?? "__no_session__"}
              ref={vmlRef}
              onRetryLoadSession={handleRetryLoadSession}
              messageBlocks={messageBlocks}
              highlightBlockIndex={highlightBlock}
              // t-01412679: lazy explore-detail cache + fetch. A locate hit
              // reuses `highlightBlockIndex` (already passed below) as its
              // open hint, so the two never disagree.
              exploreDetails={sessionState?.exploreDetails}
              onFetchExploreDetail={(stubId, stub) => {
                if (selectedAgentId && currentSessionId) {
                  void useChatStore.getState().fetchExploreDetail(selectedAgentId, currentSessionId, stubId, stub);
                }
              }}
              sending={sending}
              pendingApproval={pendingApproval}
              currentSessionId={currentSessionId}
              selectedAgentId={selectedAgentId}
              agentName={agentName}
              selectedAgent={selectedAgent}
              userDisplayName={userDisplayName}
              userAvatarUrl={userAvatarUrl}
              userBuiltinAvatarId={userBuiltinAvatarId}
              userSpeakerKind={userSpeakerKind}
              userAgentId={userAgentId}
              userAgentVersion={userAgentVersion}
              onApprove={handleToolApprove}
              onCancelTool={handleToolCancel}
              toolProgress={toolProgressByToolCallId}
              isThinking={isThinking}
              thinkingContent={thinkingContent}
              thinkingStartTime={thinkingStartTime}
              t={t}
              adapter={adapter}
              scrollContainerRef={messagesContainerRef}
              isLoadingSession={isLoadingSession}
              loadError={loadError}
              messages={messages}
              backgroundShellJobs={backgroundShellJobs}
            />
            {/* ADR-050 C5: Working indicator removed.  The v2 adapter folds
                live streaming content into blocks (isLive: true); the trailing
                live block renders via ExploreBlock / StreamingSourceBlock which
                provides more information than a static "working..." label. */}
            {/* Context compaction tail indicator (regression 2026-09-06).
                Restored as an in-flow row below the last message so it does
                not couple to the VirtualMessageList row count. During
                compaction the phase indicators are suppressed so the two
                never stack. */}
            {isCompacting && (
              <div className="mt-1 flex items-center gap-1.5" style={{ marginLeft: CHAT_INDENT_CSS }} role="status">
                <span className="shrink-0 h-1.5 w-1.5 rounded-full bg-warning-solid animate-pulse" />
                <span className="thinking-shimmer text-text-tertiary " style={{ fontSize: "var(--ui-font-size, 0.875rem)" }}>
                  {t("chatPanel.compacting")}
                </span>
              </div>
            )}
            {/* Debug paused banner — shown when the agent is in dev_mode and
                the debugger is currently in Stepping/Paused state. Provides
                F5 (resume) and F10 (step) actions directly from the chat.
                The banner renders its own bannerSlot wrapper and returns
                null when not visible, so no empty wrapper sits in the DOM
                when hidden — that empty wrapper would otherwise leave
                a mt-1.5 of dead space below the scroll viewport and cause
                a phantom scrollbar on empty sessions. */}
            <DebugPausedBanner />
            {/* 429 Retry wait banner — countdown + Skip Wait button, shown
                when LLM provider returns 429 with Retry-After > 10s. Same
                wrapper ownership as DebugPausedBanner. */}
            <RetryWaitBanner />
            {/* ADR-049: Phase indicators driven by getProcessingPhase().
                Each phase maps to a dot color; the WORD comes from
                `lib/agentActivity` — the single map every surface reads, so
                a running tool is named by what it does ("正在回忆") instead of
                the word "tool", here and in the chat view at once. `paused`
                is not handled here: DebugPausedBanner / RetryWaitBanner / the
                iteration-limit & loop-detected banners (derived from
                Paused.detail) cover all paths, and the map carries no entry
                for it. */}
            {!isCompacting && PHASE_DOTS[phase] && (
              <div className="mt-1 flex items-center gap-1.5" style={{ marginLeft: CHAT_INDENT_CSS }}>
                <span className={cn("shrink-0 h-1.5 w-1.5 rounded-full animate-pulse", PHASE_DOTS[phase])} />
                <span className="thinking-shimmer text-text-tertiary " style={{ fontSize: "var(--ui-font-size, 0.875rem)" }}>
                  {agentActivity(sessionStatus, t).text}
                </span>
              </div>
            )}
{/* Iteration limit pause — hint + Continue button */}
            {iterationLimitPaused && (
              <div className="mt-1.5 flex justify-center px-6">
                <div className="inline-flex flex-wrap items-center gap-x-2 gap-y-2 rounded-md border border-border-outer bg-chat-bubble px-4 py-2 text-text-secondary select-none  ">
                  <span
                    style={{ fontSize: "calc(var(--ui-font-size, 0.875rem) * 0.85)" }}
                  >
                    {iterationLimitPaused.message}
                  </span>
                  <button
                    onClick={handleContinue}
                    className="ml-auto flex w-fit max-w-full items-center gap-1 rounded bg-accent-strong px-2 py-0.5 text-11 font-medium text-white transition-colors hover:brightness-90"
                    style={{ fontSize: "calc(var(--ui-font-size, 0.875rem) * 0.9)" }}
                  >
                    <Play className="h-3 w-3" />
                    <span>
                      Continue ({iterationLimitPaused.iteration}/{iterationLimitPaused.maxIterations})
                    </span>
                  </button>
                </div>
              </div>
            )}
            {loopDetectedPaused && (
              <div className="mt-1.5 flex justify-center px-6">
                <div className="inline-flex flex-wrap items-center gap-x-2 gap-y-2 rounded-md border border-border-outer bg-chat-bubble px-4 py-2 text-text-secondary select-none  ">
                  <span
                    style={{ fontSize: "calc(var(--ui-font-size, 0.875rem) * 0.85)" }}
                  >
                    {loopDetectedPaused.message}
                  </span>
                  <button
                    onClick={handleContinue}
                    className="ml-auto flex w-fit max-w-full items-center gap-1 rounded bg-accent-strong px-2 py-0.5 text-11 font-medium text-white transition-colors hover:brightness-90"
                    style={{ fontSize: "calc(var(--ui-font-size, 0.875rem) * 0.9)" }}
                  >
                    <Play className="h-3 w-3" />
                    <span>Continue</span>
                  </button>
                </div>
              </div>
            )}
            {/* Ask question cards — shown when LLM asks the user questions */}
            {serverError && (
              <div className="mt-1.5 flex justify-center px-6">
                <div className="inline-flex flex-wrap items-center gap-x-2 gap-y-2 rounded-md border border-warning-border/30 bg-warning-solid/10 px-4 py-2 text-warning select-none">
                  <AlertTriangle className="h-4 w-4 shrink-0" />
                  <div className="min-w-0 flex-1">
                    <div className="whitespace-pre-wrap break-words" style={{ fontSize: "calc(var(--ui-font-size, 0.875rem) * 0.85)" }}>
                      {/* ADR-061 §19.4: ContextOverflow carries a localized
                          hint instead of the raw backend capability message */}
                      {serverError.errorType === "ContextOverflow"
                        ? t("chatError.contextOverflow")
                        : serverError.content}
                    </div>
                    {serverError.errorDetail && (
                      <details className="mt-1">
                        <summary className="cursor-pointer text-xs text-warning/70 hover:text-warning select-none">
                          Details
                        </summary>
                        <pre className="mt-1 max-h-40 overflow-auto rounded bg-black/5 dark:bg-white/5 p-2 text-xs text-warning/70 whitespace-pre-wrap break-all">
                          {serverError.errorDetail}
                        </pre>
                      </details>
                    )}
                  </div>
                  <div className="ml-auto flex w-fit items-center gap-1">
                    {/* The one control that gets a failed turn moving again.
                        Every other action here resumes something that is still
                        alive; this one re-runs a turn that already ended, which
                        is the only way back from a bad model or an exhausted
                        quota — the case an agent-to-agent execution session
                        cannot recover from on its own, because the dispatching
                        agent was told "failed" and will not retry. */}
                    <button
                      onClick={() => {
                        if (!selectedAgentId || !currentSessionId) return;
                        const sid = currentSessionId;
                        const aid = selectedAgentId;
                        void sessionControl
                          .retryTurn(aid, sid)
                          .then(() => clearServerError(aid, sid))
                          .catch((err: unknown) => {
                            log.warn("[ChatPanel] retry failed:", err);
                          });
                      }}
                      className="flex w-fit items-center gap-1 rounded bg-warning-solid px-2 py-0.5 text-11 font-medium text-white transition-colors hover:brightness-90"
                      style={{ fontSize: "calc(var(--ui-font-size, 0.875rem) * 0.9)" }}
                    >
                      <RefreshCw className="h-3 w-3" />
                      <span>{t("chatError.retry")}</span>
                    </button>
                    <button
                      onClick={() => {
                        if (selectedAgentId && currentSessionId) {
                          clearServerError(selectedAgentId, currentSessionId);
                        }
                      }}
                      className="flex w-fit items-center gap-1 rounded bg-warning-solid px-2 py-0.5 text-11 font-medium text-white transition-colors hover:brightness-90"
                      style={{ fontSize: "calc(var(--ui-font-size, 0.875rem) * 0.9)" }}
                    >
                      <X className="h-3 w-3" />
                      <span>Dismiss</span>
                    </button>
                  </div>
                </div>
              </div>
            )}
            {/* ADR-135 D12 U4: projected subagent approvals (no parent tool row).
                Hidden under capsule overlay — that path uses the z-30 strip above. */}
            {!subagentReadonly && projectedApprovals.length > 0 && (
              <div className="space-y-2 px-4" data-testid="subagent-projected-approvals">
                {projectedApprovals.map((approval) => (
                  <div
                    key={approval.request_id}
                    className="rounded-lg border border-warning-border/40 bg-warning-surface/40 px-3 py-2"
                  >
                    <div className="mb-1 text-10 font-medium uppercase tracking-wide text-warning-quiet">
                      Subagent tool approval
                    </div>
                    <div className="text-sm text-fg">
                      <span className="font-medium">{approval.tool_name}</span>
                      {approval.shell_command?.preview || approval.params_summary ? (
                        <span className="ml-2 text-fg-quiet">
                          {approval.shell_command?.preview || approval.params_summary}
                        </span>
                      ) : null}
                    </div>
                    <div className="mt-2 flex gap-2">
                      <button
                        type="button"
                        className="rounded bg-danger/15 px-2.5 py-1 text-xs text-danger hover:bg-danger/25"
                        onClick={() => void handleToolApprove("deny", approval)}
                      >
                        Deny
                      </button>
                      <button
                        type="button"
                        className="rounded bg-accent/15 px-2.5 py-1 text-xs text-accent hover:bg-accent/25"
                        onClick={() => void handleToolApprove("allow", approval)}
                      >
                        Allow
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
            {/* Hidden under capsule overlay — that path uses the z-30 strip above. */}
            {!subagentReadonly && pendingQuestions.length > 0 && (
              <div className="space-y-1">
                {/* Progress indicator */}
                <div className="flex items-center gap-2 px-1">
                  <div className="flex items-center gap-1.5 text-xs text-text-tertiary ">
                    <span className="font-medium text-text-secondary ">
                      {currentQuestionIndex + 1} / {pendingQuestions.length}
                    </span>
                    <span>{t("askQuestionCard.questions")}</span>
                  </div>
                  {pendingQuestions.length > 1 && (
                    <div className="flex items-center gap-1 ml-auto">
                      <button
                        onClick={() => setCurrentQuestionIndex((i) => Math.max(0, i - 1))}
                        disabled={currentQuestionIndex === 0}
                        className="rounded p-0.5 text-text-tertiary hover:text-text-tertiary disabled:opacity-30 disabled:cursor-not-allowed transition-colors"
                        aria-label={t("askQuestionCard.previous")}
                      >
                        <ChevronLeft className="h-3.5 w-3.5" />
                      </button>
                      {/* Dots */}
                      <div className="flex items-center gap-1 mx-1">
                        {pendingQuestions.map((_, idx) => (
                          <button
                            key={idx}
                            onClick={() => setCurrentQuestionIndex(idx)}
                            className={`h-1.5 w-1.5 rounded-full transition-all ${
                              idx === currentQuestionIndex
                                ? "bg-loading w-3"
                                : "bg-surface-strong hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                            }`}
                            aria-label={`${t("askQuestionCard.goTo")} ${idx + 1}`}
                          />
                        ))}
                      </div>
                      <button
                        onClick={() => setCurrentQuestionIndex((i) => Math.min(pendingQuestions.length - 1, i + 1))}
                        disabled={currentQuestionIndex === pendingQuestions.length - 1}
                        className="rounded p-0.5 text-text-tertiary hover:text-text-tertiary disabled:opacity-30 disabled:cursor-not-allowed transition-colors"
                        aria-label={t("askQuestionCard.next")}
                      >
                        <ChevronRight className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  )}
                </div>
                {/* Current question card */}
                <AskQuestionCard
                  key={pendingQuestions[currentQuestionIndex].request_id}
                  event={pendingQuestions[currentQuestionIndex]}
                  agentId={selectedAgentId ?? ""}
                  sessionId={currentSessionId}
                  onAnswer={handleQuestionAnswer}
                />
              </div>
            )}
            {/* The blank below the last row — the LAST content of the scroll
                container, so the bottom every anchor writes to is the bottom
                of the blank, not the bottom of the last bubble. See
                ../../lib/transcriptBottomSpace.ts. */}
            {messageBlocks.length > 0 && <TranscriptBottomSpace />}
          </OverlayScrollbar>
          {/* Turn rail — the transcript's own navigation (./TurnRail.tsx).
              A proportional scrollbar cannot answer "which exchange is this". */}
          <TurnRail
            ref={railRef}
            marks={railMarkList}
            activeIndex={railActiveIndex}
            previewOf={handleTurnPreview}
            onSelectTurn={handleSelectTurn}
            className="absolute right-1 top-0 bottom-0 z-10 w-7 animate-in fade-in"
          />
          {/* Scroll-to-top button - visible when scrolled down > 1 screen.
              Default opacity is reduced so the button does not visually crowd
              the chat content; it goes fully opaque on hover/focus for clear
              affordance. The existing `transition-all` covers the opacity
              animation, and the `hover:bg-[var(--color-accent)]/10` background change is
              independent of the opacity change so both compose cleanly. */}
          {scrollController.showScrollToTop && (
            <button
              onClick={scrollController.jumpToTop}
              className="absolute top-3 right-4 z-10 rounded-full bg-surface-hover border border-border-outer shadow-md p-1.5 opacity-40 hover:opacity-100 focus-visible:opacity-100 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 transition-all animate-in fade-in zoom-in"
              aria-label="Scroll to top"
            >
              <ChevronsUp className="h-4 w-4 text-text-tertiary " />
            </button>
          )}
          {/* Scroll-to-bottom button — visible when scrolled up > 1 screen.
              Same default-reduced / hover-full-opacity treatment as the
              scroll-to-top button for visual consistency. */}
          {scrollController.showScrollToBottom && (
            <button
              onClick={scrollController.jumpToBottom}
              className="absolute bottom-3 right-4 z-10 rounded-full bg-surface-hover border border-border-outer shadow-md p-1.5 opacity-40 hover:opacity-100 focus-visible:opacity-100 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 transition-all animate-in fade-in zoom-in"
              aria-label={t("chatPanel.ariaLabelScrollToBottom")}
            >
              <ChevronsDown className="h-4 w-4 text-text-tertiary " />
            </button>
          )}
        </div>

        {/* Todo list box — above the message queue, same collapsible style.
          Shows current task list from todo_write tool calls.
          `mx-[61px]` lines the box's two edges up with the composer's two round
          controls: 24 (the composer wrapper's own `mx-6`) + 5 (capsule
          `px-[5px]`) + 32 (the circle) = 61 — the capsule is borderless now, so
          no 1px for the old hairline. The same arithmetic the bottom strip uses
          as `pl-[38px]`, plus the `mx-6` outside it. */}
        {todos.length > 0 && (
          <div className="mx-[61px] mb-0 rounded-t-md border border-b-0 border-border-outer bg-chat-bubble/80 overflow-hidden">
            <button
              className={cn(
                "fixed-radius flex items-center w-full px-2.5 py-1.5 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 transition-colors",
                !session.todosCollapsed && "border-b border-border-divider"
              )}
              onClick={() => session.setTodosCollapsed(!session.todosCollapsed)}
            >
              {session.todosCollapsed ? (
                <ChevronRight className="h-3 w-3 mr-1 text-text-tertiary  shrink-0" />
              ) : (
                <ChevronDown className="h-3 w-3 mr-1 text-text-tertiary  shrink-0" />
              )}
              <span className="min-w-0 truncate text-10 font-medium text-text-tertiary  uppercase tracking-wider">
                {(() => {
                  const completed = todos.filter(t => t.status === "completed").length;
                  const total = todos.length;
                  const currentTodo = todos.find(t => t.status === "in_progress");
                  const isAllCompleted = completed === total && total > 0;
                  return (
                    <>
                      <span className="inline whitespace-nowrap">{t("chatPanel.taskList", { completed, total })}</span>
                      {!isAllCompleted && currentTodo && (
                        <>
                          <span className="inline-block w-8"/>
                          <span className="normal-case text-text-tertiary  truncate">
                            {t("chatPanel.currentTask", { current: currentTodo.content })}
                          </span>
                        </>
                      )}
                    </>
                  );
                })()}
              </span>
            </button>
            {/* `divide-y`, not one `border-b` per row: pill-radius mode squares
                a `.list-row` back off only inside a divided list (globals.css),
                otherwise the hairline between two rows curls into a stack of
                little cards. `h-8` rows + `max-h-32` (4 rows): the scroll cap
                lands on a row boundary instead of slicing the last one in half. */}
            {!session.todosCollapsed && (
              <div className="max-h-32 overflow-y-auto divide-y divide-border-divider">
                {todos.map((item) => {
                  const isCompleted = item.status === "completed";
                  const isInProgress = item.status === "in_progress";
                  return (
                    <div
                      key={item.id}
                      className={`flex h-8 items-start gap-1.5 px-2.5 py-1.5 ${listRowHover}`}
                    >
                      <span className={cn(
                        "shrink-0 mt-0.5 select-none",
                        isCompleted
                          ? "text-text-tertiary "
                          : isInProgress
                            ? "text-text-tertiary "
                            : "text-text-tertiary "
                      )}>
                        {isCompleted ? (
                          <CircleDot className="h-3.5 w-3.5" strokeWidth={2.25} />
                        ) : isInProgress ? (
                          <Loader className="h-3.5 w-3.5 animate-spin" strokeWidth={2.25} />
                        ) : (
                          <Circle className="h-3.5 w-3.5" strokeWidth={2.25} />
                        )}
                      </span>
                      <span className={cn(
                        "flex-1 min-w-0 text-xs leading-relaxed truncate",
                        isCompleted
                          ? "text-text-tertiary  line-through"
                          : isInProgress
                            ? "text-text-secondary  font-medium"
                            : "text-text-secondary "
                      )}>
                        {item.content}
                      </span>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}

        {/* ADR-099 (design 27 §5.5.5): server-side pending queue — messages
          routed into this session while it is busy (e.g. forwarded from a
          chat). This is a read-only mirror of the backend state, distinct
          from the local draft queue below (which is frontend-only). */}
        {pendingIntents.length > 0 && (
          <div className={cn(
            "mx-[61px] mb-0 border border-b-0 border-border-outer bg-chat-bubble/80 overflow-hidden",
            todos.length > 0 ? "" : "rounded-t-md"
          )}>
            <div className="flex items-center px-2.5 py-1.5 border-b border-border-divider">
              <span className="text-10 font-medium text-text-tertiary  uppercase tracking-wider">
                {t("chatPanel.pendingQueue", { count: pendingIntents.length })}
              </span>
            </div>
            <div className="max-h-32 overflow-y-auto divide-y divide-border-divider">
              {pendingIntents.map((p, i) => (
                <div
                  key={p.message_id || i}
                  className={`flex h-8 items-start gap-1.5 px-2.5 py-1.5 ${listRowHover}`}
                >
                  <span className="shrink-0 text-10 mt-0.5 text-text-tertiary  select-none">{i + 1}.</span>
                  <span className="flex-1 min-w-0 text-xs text-text-secondary truncate leading-relaxed">
                    {p.preview || t("chatPanel.pendingNoPreview")}
                  </span>
                  {p.from_chat && (
                    <span className="shrink-0 text-10 mt-0.5 px-1.5 py-0.5 rounded-sm bg-chat-badge text-text-secondary">
                      {t("chatPanel.pendingFromChat")}
                    </span>
                  )}
                </div>
              ))}
            </div>
          </div>
        )}

        {/* Composer. The wrapper is transparent — the capsule (`bg-chat-input-top`,
            card shadow, 22px radius) is the only raised surface, and
            everything that belongs to the message being written stays INSIDE it:
            skill badge, attachment chips, banners, the field, `+` and the three
            icon buttons. Model / reasoning / workspace sit BELOW the capsule on
            the page background, where the responsive fold still owns them.
            ADR-135 D12 U3: hidden while a subagent capsule is active. */}
        {!subagentReadonly && (
          <>
            <div className={COMPOSER_WRAP_CN}>
            {/* Vendor CLI install / login — adsorbed capsule ABOVE the input
                shell (not nested inside it). Prefer install over login. */}
            {externalUi?.showInstallCard && !installCardDismissed ? (
              <ExternalInstallCard
                engineKind={externalUi.engineKind}
                install={externalUi.install}
                host={loginHost}
                nodeLabel={agentNodeLabel}
                onInstall={
                  selectedAgentId && externalUi.install?.can_install
                    ? async () => {
                        try {
                          await ensureVendorCli(selectedAgentId);
                          refreshExternalUi();
                        } catch (err) {
                          addToast({
                            type: "error",
                            message: `${t("external.install.actionFailed")}: ${
                              err instanceof Error ? err.message : String(err)
                            }`,
                          });
                        }
                      }
                    : undefined
                }
                onRepairPath={
                  selectedAgentId && externalUi.install?.can_repair_path
                    ? async () => {
                        try {
                          await repairVendorCliPath(selectedAgentId);
                          refreshExternalUi();
                        } catch (err) {
                          addToast({
                            type: "error",
                            message: `${t("external.install.actionFailed")}: ${
                              err instanceof Error ? err.message : String(err)
                            }`,
                          });
                        }
                      }
                    : undefined
                }
                onDismiss={() => setInstallCardDismissed(true)}
              />
            ) : externalUi?.showLoginCard && !loginCardDismissed ? (
              <ExternalLoginCard
                engineKind={externalUi.engineKind}
                loginHintI18n={externalUi.loginHintI18n}
                login={externalUi.login}
                host={loginHost}
                nodeLabel={agentNodeLabel}
                onLaunchLogin={
                  selectedAgentId &&
                  loginHost === "local" &&
                  externalUi.login?.can_launch
                    ? async () => {
                        try {
                          await launchVendorCliLogin(selectedAgentId);
                          // Soft-poll while the user finishes browser OAuth.
                          const gen = ++loginPollGenRef.current;
                          const started = Date.now();
                          const tick = () => {
                            if (loginPollGenRef.current !== gen) return;
                            refreshExternalUi();
                            if (Date.now() - started < 120_000) {
                              window.setTimeout(tick, 4000);
                            }
                          };
                          window.setTimeout(tick, 4000);
                        } catch (err) {
                          addToast({
                            type: "error",
                            message: `${t("external.login.actionFailed")}: ${
                              err instanceof Error ? err.message : String(err)
                            }`,
                          });
                        }
                      }
                    : undefined
                }
                onRefresh={() => refreshExternalUi()}
                onDismiss={() => {
                  if (selectedAgentId) dismissExternalLoginCard(selectedAgentId);
                  setLoginCardDismissed(true);
                }}
              />
            ) : null}
          <div className={COMPOSER_SHELL_CN}>
            {/* Active skill badge */}
            {activeSkill && (
              <div className="flex items-center gap-1 px-3 pt-2">
                <span className={composerChip}>
                  /{activeSkill.name}
                  <button
                    type="button"
                    onClick={clearActiveSkill}
                    className="ml-0.5 inline-flex items-center justify-center rounded-sm hover:bg-[var(--color-accent)]/15"
                    aria-label={t("chatPanel.ariaLabelClearActiveSkill")}
                  >
                    <X size={12} />
                  </button>
                </span>
              </div>
            )}

            {/* Pending attachment chips (ADR-046: unified entry-point).
                Documents use the existing `DocumentChip`; images get a thumbnail
                variant. Both render from `pendingAttachedItems`. */}
            {/* `pt-1 pb-2`, not `pt-2`: this row sits directly on the field row,
                whose left `+` is a 32px circle filling that row's whole height.
                With no bottom padding a 56px thumbnail came to rest against the
                `+` while the capsule's own `py-[5px]` plus `pt-2` left 13px of
                air above it. 4+5 above, 8 below — the same margin on both sides. */}
            {session.pendingAttachedItems.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5 px-3 pb-2 pt-1">
                {session.pendingAttachedItems.map((p) => {
                  const item = p.item;
                  // Workspace reference: already-resolved `attached_*` items.
                  if (item && (item.type === "attached_file"
                    || item.type === "attached_selection"
                    || item.type === "attached_folder")) {
                    return (
                      <DocumentChip
                        key={p.tempId}
                        filename={item.name}
                        format="workspace"
                        status={p.status}
                        errorMessage={p.errorMessage}
                        onRemove={() => handleRemovePending(p.tempId)}
                      />
                    );
                  }
                  // Image upload (resolved). Always fetch via AttachmentChipRow
                  // — a parked `localUrl` (asset:// / clipboard temp) can die
                  // after leave/remount, and a bare `/api/agents/.../files/...`
                  // <img src> never reaches the auth interceptor. In-flight
                  // previews still use `localUrl` below while `item` is absent.
                  if (item && item.type === "image_upload") {
                    return (
                      <AttachmentChipRow
                        key={p.tempId}
                        item={item}
                        agentId={selectedAgentId}
                        onRemove={() => handleRemovePending(p.tempId)}
                      />
                    );
                  }
                  // Pre-upload preview for an image that has only a localUrl.
                  if (!item && p.localUrl) {
                    return (
                      <div
                        key={p.tempId}
                        className="fixed-radius group relative h-14 w-14 shrink-0 overflow-hidden rounded-md border border-border-outer"
                      >
                        <img
                          src={p.localUrl}
                          alt=""
                          className="h-full w-full object-cover opacity-60"
                        />
                        {p.sentBytes != null && (
                          <span className="pointer-events-none absolute inset-x-0 bottom-0 bg-black/55 py-0.5 text-center text-xs leading-tight text-white">
                            {p.sizeBytes
                              ? uploadPercent(p.sentBytes, p.sizeBytes)
                              : formatBytes(p.sentBytes)}
                          </span>
                        )}
                        <button
                          type="button"
                          onClick={() => handleRemovePending(p.tempId)}
                          className="absolute -right-0.5 -top-0.5 flex h-4 w-4 items-center justify-center rounded-full bg-danger-solid text-white opacity-0 transition-opacity group-hover:opacity-100"
                          aria-label="Remove attachment"
                        >
                          <X size={10} />
                        </button>
                      </div>
                    );
                  }
                  // Document upload (or upload-in-flight without resolved item).
                  // `item` only exists after the server answers, so the in-flight
                  // chip falls back to the name and size recorded at pick time.
                  const isFileUpload = item?.type === "file_upload";
                  const filename = isFileUpload ? item.filename : (p.filename ?? "");
                  const format = isFileUpload ? item.format : "";
                  const size = isFileUpload ? item.sizeBytes : p.sizeBytes;
                  return (
                    <DocumentChip
                      key={p.tempId}
                      filename={filename}
                      format={format}
                      size={size}
                      sentBytes={p.status === "uploading" ? p.sentBytes : undefined}
                      status={p.status}
                      errorMessage={p.errorMessage}
                      onRemove={() => handleRemovePending(p.tempId)}
                    />
                  );
                })}
              </div>
            )}
            {/* Attached context chips (from right-click "Add to Chat") */}
            <AttachedContextChips />

            {/* Text field row: `+` on the left, the three icon buttons on the
                right, the text between them — one line tall until the draft
                wraps, then the field grows to six lines (see
                `useAutoGrowTextarea`) and scrolls past that.
                A `<textarea>` scrolls its own content, so the wrapper form of
                the overlay scrollbar cannot own it: the host div supplies the
                positioning context and the `:hover` reveal, the viewport class
                on the textarea hides the OS bar, and `OverlayScrollTarget`
                paints the same floating thumb the rest of the app uses. */}
          <div className="flex items-end gap-1.5 p-0">
              {/* `+` menu — one trigger for everything the message can carry:
                  skills, MCP server / tool switches, builtin tool switches and
                  attachments (ADR-076: every entry is a session write, so a
                  shared read-only session disables the whole trigger rather
                  than half of it). */}
              <ComposerPlusMenu
                readOnly={readOnlySession}
                disabled={!selectedAgentId || !currentSessionId}
                surfaces={externalUi?.surfaces ?? null}
                onPickAttachments={() => void handleFileUpload()}
                onPickScreenshot={() => {
                  void startScreenshot();
                }}
                onCreateSession={handleCreateSession}
                visibilityItem={
                  selectedAgentId && currentSessionId ? (
                    <SessionVisibilityMenuItem
                      agentId={selectedAgentId}
                      sessionId={currentSessionId}
                    />
                  ) : undefined
                }
                buttonClassName={cn(toolbarIconButton, composerPlusButton)}
              />
              <div className={cn(OVERLAY_SCROLL_HOST_CLASS, "min-h-0 min-w-0 flex-1")}>
                <textarea
                  ref={textareaRef}
                  rows={1}
                  value={session.inputValue}
                  onChange={(e) => session.setInputValue(e.target.value)}
                  placeholder={readOnlySession
                    ? t("chatPanel.readOnlySessionPlaceholder")
                    : t(
                        `chatPanel.${getInputPlaceholderKey(gatewayStatus, effectiveConnection, !!activeSkill, sending)}`,
                      )}
                  disabled={inputDisabled || readOnlySession}
                  className={cn(
                    "block min-h-0 w-full resize-none border-0 bg-transparent py-[5px] px-1.5 leading-[22px] outline-none placeholder:text-text-disabled  disabled:cursor-not-allowed disabled:opacity-50 overflow-y-auto",
                    OVERLAY_SCROLL_VIEWPORT_CLASS,
                  )}
                  style={{ fontSize: "var(--ui-font-size, 0.875rem)", height: COMPOSER_FIELD_ONE_LINE_PX }}
                  onKeyDown={(e) => {
                    if (e.key !== "Enter" || e.shiftKey) return;
                    // On macOS, compositionEnd fires before keydown(Enter) when the user
                    // presses Enter to confirm an IME selection. isComposing is already
                    // false by then, so we check a time window instead.
                    const elapsed = Date.now() - lastCompositionEndRef.current;
                    if (elapsed < 300) return; // IME confirmation — do not send
                    e.preventDefault();
                    // Enter is ALWAYS a send action — never a stop.
                    // To stop, the user MUST click the Stop button (handleStop).
                    // Rationale: spurious Enter events (macOS keyboard repeat, WKWebView
                    // focus/keyboard quirks during window resize, accidental keypresses)
                    // previously triggered urgent_stop and silently killed the stream.
                    //
                    // While a turn runs this is the same "send and interrupt" action
                    // as the composer button (it used to park the draft in a local
                    // queue that only a second stop click could release).
                    handleSend();
                  }}
                  onCompositionEnd={() => {
                    lastCompositionEndRef.current = Date.now();
                  }}
                  onPaste={handlePaste}
                  onContextMenu={handleTextareaContextMenu}
                />
                <OverlayScrollTarget targetRef={textareaRef} />
              </div>
              {/* Trailing cluster — model, context usage, send/stop. All of it
                  lives on the input row: there is no strip below the capsule
                  any more, so nothing may hang off its bottom edge. */}
              {/* Two groups on purpose. The model pill is a drawer that
                  widens to its label, so the row must be able to squeeze it
                  back inside the input box — but ONLY it: `shrink-0` on the
                  cluster alone pushed the label past the card, and letting
                  the whole cluster give squeezed the icon wrappers instead
                  (they are `min-w-0` Tooltip boxes), which slid the send
                  button off the padding and onto the border line. So the
                  pill shrinks, the icons never do. */}
              <div className="flex min-w-0 items-center gap-1">
                {/* Model switcher — the button doubles as the current-model
                    indicator (single-model setups still need to SEE which model
                    is in use) and carries the reasoning depth as a second-level
                    menu, plus the "Add Models" entry point. Only enabled when
                    the agent is running. */}
                {selectedAgent?.alive &&
                  (externalUi == null || externalUi.showModelPicker) &&
                  (availableModels.length > 0 ? (
                    <ModelMenu
                      models={availableModels}
                      accountsByProvider={providerAccounts}
                      currentModel={currentModel}
                      currentProvider={currentProvider}
                      currentAccountId={currentAccountId}
                      onSelect={(m, p, a) => selectedAgentId && setCurrentModel(m, p, selectedAgentId, a)}
                      btnId="model"
                      readOnly={readOnlySession}
                      drawerLabel
                      effort={
                        externalUi && !externalUi.showReasoningPicker
                          ? null
                          : currentReasoningEffort
                      }
                      effortLevels={
                        externalUi && !externalUi.showReasoningPicker
                          ? []
                          : currentModelReasoningLevels
                      }
                      onEffortChange={
                        externalUi && !externalUi.showReasoningPicker
                          ? undefined
                          : (e) => selectedAgentId && setReasoningEffort(e, selectedAgentId)
                      }
                    />
                  ) : (
                    // No provider configured: the pill IS the way out — it
                    // used to render nothing at all here, so the composer
                    // silently looked model-less with no hint why.
                    <ConfigureModelButton />
                  ))}
                {/* Icons never shrink — see the cluster header. */}
                <div className="flex shrink-0 items-center gap-1">
                {/* Context usage — Host usage ring; hide when Profile says usage=false. */}
                {selectedAgentId && currentSessionId && (externalUi == null || externalUi.surfaces.usage) && (
                  <ContextUsageIcon agentId={selectedAgentId} sessionId={currentSessionId} />
                )}

                {/* Send/Stop button with tooltip above.
                    One control, and the icon says what the click does
                    (`composerButtonState`, derived once above):
                      - a draft is present      → Send   (while running: sends
                                                          AND interrupts the turn)
                      - running, empty composer → Square (stop)
                      - idle, empty composer    → Send   (silent no-op, as before)
                    The old three-way behaviour (queue / send-queue-and-stop /
                    stop) is gone: parking the draft first was a click that only
                    delayed delivery. */}
                <Tooltip content={t(`chatPanel.${composer.labelKey}`)}>
                  <button
                    // The `sending` branch needs its own `disabled:` styles too:
                    // a viewer watching the owner's stream lands here with the
                    // button disabled, and an unstyled disabled button reads as
                    // a live stop control.
                    className={cn(toolbarIconButton, composerSendButton, sending && "opacity-70")}
                    onClick={composer.mode === "stop" ? handleStop : handleSend}
                    disabled={composer.disabled}
                    aria-label={t(`chatPanel.${composer.labelKey}`)}
                  >
                    {composer.mode === "stop" ? <Square size={16} fill="currentColor" /> : <Send size={16} />}
                  </button>
                </Tooltip>
                </div>
              </div>
            </div>
          </div>
          {/* Custom right-click menu — Tauri WebViews don't render the
              browser's native textarea menu, so we mount our own. */}
          <ContextMenu
            isOpen={textareaMenu.isOpen}
            menuProps={textareaMenu.menuProps}
            items={textareaMenuItems}
            payload={textareaMenu.payload}
            selectionAtOpen={textareaMenu.selectionAtOpen}
            onClose={textareaMenu.close}
          />

        </div>
          </>
        )}
      </div>

      {/* Image unsupported dialog */}
      <UnsupportedImageDialog
        open={session.showImageUnsupportedDialog}
        models={session.imageCapableModels}
        onSelect={(model: string, provider: string) => {
          if (selectedAgentId) {
            setCurrentModel(model, provider, selectedAgentId);
            session.setShowImageUnsupportedDialog(false);
          }
        }}
        onClose={() => session.setShowImageUnsupportedDialog(false)}
      />
    </>
  );
}

/** Shell tools (bash, powershell, shell) need Terminal icon and command preview. */

/** Dialog shown when user tries to upload an image but the current model doesn't support it */
function UnsupportedImageDialog({
  open,
  models,
  onSelect,
  onClose,
}: {
  open: boolean;
  models: ModelEntry[];
  onSelect: (model: string, provider: string) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  if (!open) return null;

  return (
    <div className="fixed inset-0 z-[60] flex items-center justify-center bg-modal-overlay" onClick={onClose}>
      <div
        className={cn(DIALOG_FRAME_CLASS, "flex w-[400px] flex-col overflow-hidden")}
        onClick={(e) => e.stopPropagation()}
      >
        <h3 className="shrink-0 px-6 pt-6 pb-2 text-sm font-semibold text-text ">
          {t("chatPanel.imageUnsupportedTitle")}
        </h3>
        <p className="px-6 pb-4 text-xs text-text-tertiary ">
          {t("chatPanel.imageUnsupportedDesc")}
        </p>

        <div className="max-h-[240px] overflow-y-auto px-6 pb-2">
          {models.map((m) => (
            <button
              key={`${m.name}::${m.provider}`}
              type="button"
              onClick={() => {
                onSelect(m.name, m.provider);
              }}
              className={`flex w-full items-center justify-between px-2.5 py-1.5 text-xs transition-colors rounded-md text-text-secondary  ${listRowHover}`}
            >
              <span className="flex items-center gap-1.5 min-w-0">
                <Image size={12} className="shrink-0 text-info" />
                <span className="font-medium truncate">
                  {(() => {
                    if (!m.name.includes('/')) return m.name;
                    const parts = m.name.split('/');
                    const prefix = parts[0];
                    const modelName = parts.slice(1).join('/');
                    return modelName.length > prefix.length ? modelName : m.name;
                  })()}
                </span>
                <span className="flex items-center gap-0.5 shrink-0">
                  {m.tool_call && <Wrench size={10} className="text-text-tertiary" />}
                  {m.reasoning && <Brain size={10} className="text-purple-400" />}
                </span>
              </span>
              <span className="text-10 text-text-tertiary  shrink-0 ml-2">
                {m.provider}
              </span>
            </button>
          ))}
        </div>

        <div className="shrink-0 flex items-center justify-end gap-2 border-t border-border-divider px-6 py-4">
          <button
            onClick={onClose}
            className="rounded-md px-4 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
          >
            {t("chatPanel.close")}
          </button>
        </div>
      </div>
    </div>
  );
}

/**
 * Group flat `models` into `[provider, model[]]` pairs sorted
 * alphabetically (case-insensitive) by provider, then by model name.
 *
 * Stable ordering matters because the menu has a hover-fly-out anchored
 * to a specific row's viewport rect; if providers reshuffle on every
 * vault reload, the fly-out's cached position desyncs from the row the
 * user is actually hovering (deepseek used to jump from first to last).
 *
 * `query` filters both `model.name` and `model.provider` (case-insensitive
 * substring) — empty string disables the filter.
 *
 * Exported for unit testing; the ModelMenu's own useMemo is the only
 * call site.
 */
export function groupModelsByProvider<
  T extends { name: string; provider: string },
>(
  models: T[],
  query: string,
): Array<readonly [string, T[]]> {
  const q = query.trim().toLowerCase();
  const map = new Map<string, T[]>();
  for (const m of models) {
    if (q && !m.name.toLowerCase().includes(q) && !m.provider.toLowerCase().includes(q)) continue;
    const bucket = map.get(m.provider);
    if (bucket) bucket.push(m);
    else map.set(m.provider, [m]);
  }
  const cmp = (a: string, b: string) => a.toLowerCase().localeCompare(b.toLowerCase());
  return Array.from(map.entries())
    .map(([provider, ms]) => [provider, [...ms].sort((a, b) => cmp(a.name, b.name))] as const)
    .sort(([a], [b]) => cmp(a, b));
}

/**
 * Model selector popup. Models are grouped by provider (sticky header);
 * when a provider holds more than one API key, picking a model drills into
 * an account level (`provider → model → account`) instead of silently using
 * the first key. Single-key providers keep the flat two-level behaviour.
 */
export function ModelMenu({
  models,
  accountsByProvider,
  currentModel,
  currentProvider,
  currentAccountId,
  onSelect,
  textHidden,
  wrapperRef: externalRef,
  btnId,
  readOnly,
  readOnlyTip,
  effort,
  effortLevels,
  onEffortChange,
  drawerLabel,
}: {
  models: { name: string; provider: string; tool_call?: boolean; reasoning?: boolean; reasoning_efforts?: readonly string[]; input_modalities?: string[] }[];
  /** Accounts per provider id; provider missing or single-entry = no account level */
  accountsByProvider: Record<string, ProviderAccount[]>;
  currentModel: string | null;
  currentProvider: string | null;
  currentAccountId: string | null;
  onSelect: (model: string, provider: string, accountId?: string) => void;
  textHidden?: boolean;
  /** Optional external ref merged with the internal click-outside ref */
  wrapperRef?: React.Ref<HTMLDivElement>;
  /** Toolbar button id used by ChatPanel's collapse observer */
  btnId?: string;
  /** ADR-076 §决策 4: session is not writable by the signed-in account. */
  readOnly?: boolean;
  /** Override for the read-only tooltip. The ADR-076 default ("session is
   *  shared") only fits the execution view — the Chat surface renders the
   *  same chips read-only for a different reason (they are display mirrors
   *  of the agent's config, not shared-session locks), so it passes its
   *  own wording here. */
  readOnlyTip?: string;
  /** Current reasoning depth. Non-null = the model reasons, so the menu carries
   *  a depth slider right under its title. Null/absent = the menu is a plain
   *  model list. */
  effort?: string | null;
  /** The depth levels the current model declares (models.dev
   *  `reasoning_options`). Undefined = unknown -> the generic level set. */
  effortLevels?: readonly string[];
  onEffortChange?: (effort: string) => void;
/** Drawer trigger (the composer pill): a circle with only the logo until the
   *  pointer is inside (or its own menu is open), then the full capsule — see
   *  `composerModelPill` / `composerModelPillDrawer`. */
  drawerLabel?: boolean;
}) {
  const { t } = useTranslation();
  // Reasoning depth options: `Auto` / `Off` carry no depth level, so they are
  // valid for every model; the rest are the levels the model declares. `Off`
  // means "do not control reasoning" — the parameter is omitted from the
  // request (the backend never sends `none`, which some vendors reject).
  const effortOptions: { value: string; label: string }[] =
    effort == null
      ? []
      : [
          { value: "auto", label: t("chatPanel.reasoningAuto") },
          { value: "off", label: t("chatPanel.reasoningOff") },
          ...reasoningLevelsFor(effortLevels).map((level) => ({
            value: level,
            label: t(`chatPanel.reasoning${level[0].toUpperCase()}${level.slice(1)}`),
          })),
        ];
  // An effort the current model does not declare (an older session, a model
  // swapped under it) falls back to the "auto" label rather than a hard-coded
  // English one that would then disagree with the menu.
  const currentEffort = effortOptions.find((o) => o.value === effort) ?? effortOptions[0];
  /** Thumb position while a drag is in flight; the pick is committed on
   *  release, so one gesture does not write a config per level it crosses. */
  const [draftEffort, setDraftEffort] = useState<number | null>(null);
  const effortIdx = draftEffort ?? Math.max(0, effortOptions.findIndex((o) => o.value === effort));
  /** What the slider *shows*: the drag in progress, not the last committed pick. */
  const shownEffort = effortOptions[effortIdx] ?? currentEffort;
  /** Thumb centre, as a % of the track — each level owns the middle of its
   *  segment, so the thumb never hangs over the track's rounded ends. */
  const effortPct = ((effortIdx + 0.5) / Math.max(1, effortOptions.length)) * 100;
  useEffect(() => setDraftEffort(null), [effort]);
  /** Commit a slider release. `effort` may be a level the model no longer
   *  declares, so compare against the option we resolved, not the raw prop. */
  const commitEffort = (i: number) => {
    const opt = effortOptions[i];
    if (opt && opt.value !== currentEffort?.value) onEffortChange?.(opt.value);
  };
  const [open, setOpen] = useState(false);
  /** Drawer (composer pill): the capsule shows its label only while the
   *  pointer is inside, or while the menu is open (see `drawerLabel`). */
  const [labelOpen, setLabelOpen] = useState(false);
  const [showAddDialog, setShowAddDialog] = useState(false);
  /** The multi-key model whose account fly-out is open. */
  const [pending, setPending] = useState<
    { kind: "accounts"; name: string; provider: string } | null
  >(null);
  const internalRef = useRef<HTMLDivElement>(null);
  const ref = useMergedRef(internalRef, externalRef);


  // Close on outside click — also resets drill-down state so the fly-out
  // doesn't reappear stale on the next open.
  useEffect(() => {
    if (!open) return;
    const handler = (e: MouseEvent) => {
      const target = e.target as Node;
      // The panel AND the account fly-out are portalled out of the trigger
      // wrapper (the fly-out is a sibling of the panel, not a child), so both
      // have to be checked separately — otherwise every click inside the menu
      // closes it, and the account pick is swallowed by the mousedown that
      // starts it.
      if (
        internalRef.current?.contains(target) ||
        panelRef.current?.contains(target) ||
        flyoutRef.current?.contains(target)
      )
        return;
      closeMenu();
    };
    document.addEventListener("mousedown", handler);
    return () => document.removeEventListener("mousedown", handler);
  }, [open]);

  const closeMenu = () => {
    cancelClose();
    setOpen(false);
    setPending(null);
    setDraftEffort(null);
  };

  // Hover-to-open plumbing for the account fly-out. A short delay gives
  // the cursor time to cross the gap between row and fly-out without
  // firing a close.
  const flyoutRef = useRef<HTMLDivElement>(null);
  const rowRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const closeTimerRef = useRef<number | null>(null);
  const cancelClose = () => {
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  };
  const scheduleClose = () => {
    cancelClose();
    closeTimerRef.current = window.setTimeout(() => {
      setPending(null);
      closeTimerRef.current = null;
    }, 120);
  };

  // Fly-out placement. Anchored to the row's viewport rect (so it stays
  // glued to the row when the list scrolls), positioned via fixed coords
  // so the menu's `overflow-hidden` doesn't clip it.
  // Direction = down if there's room below the row, else up. If neither
  // side fits, pick the larger one.
  const [flyoutPos, setFlyoutPos] = useState<{
    top: number;
    left: number;
    direction: "down" | "up";
  } | null>(null);

  // Models grouped by provider, sorted alphabetically (case-insensitive)
  // by provider first, then by model name within each provider. See
  // `groupModelsByProvider` for why stable ordering is required here.
  const groups = useMemo(() => groupModelsByProvider(models, ""), [models]);

  // ── Portal placement ──────────────────────────────────────────────
  // The panel is rendered through a `document.body` portal with fixed
  // coordinates, the same rule `ComposerPlusMenu` / `ContextUsageIcon`
  // follow: the composer lives inside an `overflow-hidden` pane, so an
  // absolutely-positioned panel is HARD-CROPPED at the pane's edge — which
  // is exactly what happened once the model chip moved to the right end of
  // the input row. Placement is clamped to the viewport, so nothing crops
  // the menu and nothing can be painted over by a neighbouring pane.
  const panelRef = useRef<HTMLDivElement>(null);
  const [panelPos, setPanelPos] = useState<{ top: number; left: number } | null>(null);
  const computePanelPos = useCallback(() => {
    const anchorEl = internalRef.current;
    const panelEl = panelRef.current;
    if (!anchorEl || !panelEl) return;
    const r = anchorEl.getBoundingClientRect();
    const p = computeDropdownPlacement({
      anchor: { left: r.left, right: r.right, top: r.top, bottom: r.bottom },
      menuWidth: panelEl.offsetWidth,
      menuHeight: panelEl.offsetHeight,
      viewportWidth: window.innerWidth,
      viewportHeight: window.innerHeight,
      direction: "up",
      // Grow rightward from the trigger's left edge (the chip sits at the
      // right end of the row, so this is the only side with room).
      align: "left",
    });
    setPanelPos({ top: p.top, left: p.left });
  }, []);

  // Measure before paint so the panel never flashes at (0, 0).
  useLayoutEffect(() => {
    if (open) computePanelPos();
    else setPanelPos(null);
  }, [open, computePanelPos]);

  // Re-measure while open: the drill-down changes the panel's height, the
  // window resizes, the transcript scrolls under it.
  useEffect(() => {
    if (!open) return;
    const panelEl = panelRef.current;
    const ro =
      typeof ResizeObserver !== "undefined" && panelEl
        ? new ResizeObserver(() => computePanelPos())
        : null;
    if (ro && panelEl) ro.observe(panelEl);
    window.addEventListener("resize", computePanelPos);
    window.addEventListener("scroll", computePanelPos, true);
    return () => {
      ro?.disconnect();
      window.removeEventListener("resize", computePanelPos);
      window.removeEventListener("scroll", computePanelPos, true);
    };
  }, [open, computePanelPos]);

  // The ACCOUNT level is a side fly-out (it shows every key of the picked
  // model without re-applying a query). The REASONING level is NOT: it swaps
  // the panel body instead. A fly-out is placed from measured viewport
  // coordinates, and the model chip now sits at the far right of the input
  // row — a second floating panel opens past the pane's edge, where the
  // neighbouring panel paints over it. One box, one scroll container, a back
  // chevron: nothing to clip (same rule as `ComposerPlusMenu`).
  const accounts = pending?.kind === "accounts" ? (accountsByProvider[pending.provider] ?? []) : [];
  const visibleAccounts = accounts;

  // Fly-out placement effect — runs after `accounts` is in scope so the
  // height estimate is accurate. Anchored to the row's viewport rect so
  // it stays glued when the list scrolls. Direction picks the side with
  // enough room, else the larger side.
  useLayoutEffect(() => {
    if (pending?.kind !== "accounts") {
      setFlyoutPos(null);
      return;
    }
    // Estimate fly-out height: ~36px per account row + ~50px chrome,
    // capped by the scrollable list's max-h-[420px]. If wrong by a few
    // px the next paint re-measures via the actual DOM rect.
    const flyoutHeight = Math.min(accounts.length * 36 + 50, 420);
    const rowKey = `${pending.name}::${pending.provider}`;
    const compute = () => {
      const row = rowRefs.current.get(rowKey);
      if (!row) return;
      const rowRect = row.getBoundingClientRect();
      const spaceBelow = window.innerHeight - rowRect.bottom;
      const spaceAbove = rowRect.top;

      let direction: "down" | "up";
      let top: number;
      if (flyoutHeight <= spaceBelow) {
        direction = "down";
        top = rowRect.top;
      } else if (flyoutHeight <= spaceAbove) {
        direction = "up";
        top = rowRect.bottom - flyoutHeight;
      } else if (spaceBelow >= spaceAbove) {
        direction = "down";
        top = rowRect.top;
      } else {
        direction = "up";
        top = rowRect.bottom - flyoutHeight;
      }
      // Flip to the row's left edge when the right side runs off the window:
      // the model chip now sits at the pane's right edge, so "always right"
      // put the fly-out under the neighbouring panel.
      const FLYOUT_W = 200;
      const right = rowRect.right + 4;
      const left =
        right + FLYOUT_W > window.innerWidth - 8 ? rowRect.left - FLYOUT_W - 4 : right;
      setFlyoutPos({ top, left, direction });
    };
    compute();
    window.addEventListener("scroll", compute, true);
    window.addEventListener("resize", compute);
    return () => {
      window.removeEventListener("scroll", compute, true);
      window.removeEventListener("resize", compute);
    };
  }, [pending, accounts.length, models]);

  // Last-used account per provider — display hint only, never a preselection
  // (the user always clicks). Local storage because it is pure UI memory of
  // this machine, not session state.
  const lastUsedAccount = (provider: string) => {
    try { return localStorage.getItem(`acowork:last-account:${provider}`); } catch { return null; }
  };

  const pickModel = (name: string, provider: string) => {
    const list = accountsByProvider[provider] ?? [];
    if (list.length > 1) {
      setPending({ kind: "accounts", name, provider });
      return;
    }
    onSelect(name, provider, list[0]?.accountId);
    closeMenu();
  };

  const pickAccount = (accountId: string) => {
    if (pending?.kind !== "accounts") return;
    try { localStorage.setItem(`acowork:last-account:${pending.provider}`, accountId); } catch { /* ignore */ }
    onSelect(pending.name, pending.provider, accountId);
    closeMenu();
  };

  const modelDisplayName = (() => {
    // An empty string is "no model known yet" (a session whose config has
    // not landed, right after the model was picked elsewhere). It must stay
    // empty: `?? t("modelFallback")` let `""` through, so the pill drew a
    // chevron with no name next to it — and a chevron is the affordance for
    // "there is a name in here", not for "there is a list".
    if (currentModel === "") return "";
    if (!currentModel || !currentModel.includes('/')) return currentModel || t("chatPanel.modelFallback");
    const parts = currentModel.split('/');
    const prefix = parts[0];
    const modelName = parts.slice(1).join('/');
    return modelName.length > prefix.length ? modelName : currentModel;
  })();
  // Nothing to draw out: the drawer stays a bare logo circle, hover and open
  // menu included. See `modelDisplayName` for why the label can be empty.
  const labelAbsent = !modelDisplayName;

// The drawer's two states, decided HERE: only this component knows both
  // halves — the pointer inside the pill, or the pill's own menu open. The
  // chrome used to be CSS `:hover`, so moving the pointer into the open menu
  // dropped the padding and the background around a name that stayed
  // (correctly) visible.
  const drawerOut = !!drawerLabel && !labelAbsent && (labelOpen || open);

  return (
    <div
      className="inline-flex min-w-0"
      onMouseEnter={drawerLabel ? () => setLabelOpen(true) : undefined}
      onMouseLeave={drawerLabel ? () => setLabelOpen(false) : undefined}
    >
    <ToolbarDropdownTrigger
      // The button shows a MODEL, so the icon is resolved from the model
      // name first (claude-* → anthropic, gemini-* → google, …) and only then
      // from the provider id. That ordering is what makes it correct for a
      // custom gateway serving several vendors' models, and for an aggregate
      // one where the gateway's own name says nothing. Falls back to Layers
      // only when there's no provider at all.
      icon={
        currentProvider ? (
          <ProviderLogo providerId={currentProvider} modelId={currentModel ?? undefined} size={14} />
        ) : (
          <Layers size={14} />
        )
      }
      label={modelDisplayName}
      collapseClass="tb-model-text"
      tipClass="tb-model-tip"
      tooltip={readOnly ? (readOnlyTip ?? t("chatPanel.readOnlySession")) : t("chatPanel.selectModel")}
      open={open}
      onToggle={() => !readOnly && (open ? closeMenu() : setOpen(true))}
      disabled={readOnly}
      wrapperRef={ref}
      textHidden={textHidden || labelAbsent || (!!drawerLabel && !drawerOut)}
      btnId={btnId}
      // One of the two pill states for the drawer surfaces; every other
      // caller keeps the trigger's own toolbar-chip default.
      buttonClassName={
        drawerLabel ? (drawerOut ? composerModelPillDrawer : composerModelPill) : undefined
      }
    >
      {/* Popup menu */}
      {open && createPortal(
        <>
        {/* Main panel — model list (or the reasoning levels, see `effortView`).
            Portalled to `document.body` and `fixed`: see `computePanelPos`. */}
        <div
          ref={panelRef}
          className={cn(
            // `dialog-radius`: a popover frame steps up with the dialog
            // frames in capsule mode, so the model / reasoning menus carry
            // the same corner as the usage menu beside them.
            "dialog-radius z-[100] overflow-hidden rounded-md border shadow-lg",
            "border-border-outer bg-modal-surface dark:border-border-outer",
          )}
          style={{
            position: "fixed",
            top: panelPos?.top ?? 0,
            left: panelPos?.left ?? 0,
            // Sized by its CONTENT, not by a char-width estimate: the old
            // `longestName * 7.5px` guess over-reserved by roughly a third of
            // the box, so every row carried dead space before its check mark.
            // `max-content` measures the real text; `maxWidth` truncates the
            // ids that are genuinely too long for a popover.
            width: "max-content",
            minWidth: "168px",
            maxWidth: "min(300px, calc(100vw - 8px))",
            visibility: panelPos ? "visible" : "hidden",
          }}
        >
          {/* Menu title. `pb-2` (8px) above the divider, matching the `pt-2`
              (8px) every section below a divider starts with — the hairline
              must not sit closer to one side than to the other. */}
          <div className="px-3 pt-2.5 pb-2">
            <h2 className="text-sm font-normal text-text-secondary ">
              {t("chatPanel.modelMenuTitle")}
            </h2>
          </div>

          {/* Title / content divider — same token as the provider-section
              dividers below so the menu reads as one visual surface. */}
          <div className="border-t border-border-divider" />

          {/* Level 1: grouped model list (level 2 — a multi-key model's accounts
              fly out on the right; this panel never swaps to show it). */}
          {/* No top padding on the viewport: a sticky `top-0` header sticks to
              the scroller's padding edge, so a `pt-*` here left a 4px slit above
              the provider name that scrolled rows peeked through. The breathing
              room moved onto the header itself (`pt-2`). */}
          <OverlayScrollbar maxHeight={420} className="pb-1">
            {groups.length === 0 ? (
              <div className="px-3 py-2 text-xs text-text-tertiary">{t("chatPanel.modelMenuNoMatch")}</div>
            ) : (
              groups.map(([provider, providerModels], groupIdx) => (
                <div key={provider}>
                  {/* Divider between provider sections (color from --color-border-divider).
                      Suppressed for the first group so the menu top edge stays flush. */}
                  {groupIdx > 0 && <div className="border-t border-border-divider" />}
                  {/* Sticky so the provider stays visible while its models scroll */}
                  <div className="sticky top-0 z-10 flex items-center gap-1.5 bg-modal-surface px-3 pt-2 pb-1 text-10 font-semibold uppercase tracking-wide text-text-tertiary">
                    {/* Provider section header — no modelId on purpose: the
                        header names the *provider*, so it shows the provider's
                        own mark (or nothing). Only the trigger, which shows a
                        single selected model, resolves through the model name. */}
                    <ProviderLogo providerId={provider} size={12} />
                    <span className="truncate">{provider}</span>
                  </div>
                  {providerModels.map((m) => {
                    const isActive = m.name === currentModel && m.provider === currentProvider;
                    const drillsDown = (accountsByProvider[m.provider]?.length ?? 0) > 1;
                    return (
                      <button
                        key={`${m.name}::${m.provider}`}
                        type="button"
                        ref={(el) => {
                          const k = `${m.name}::${m.provider}`;
                          if (el) rowRefs.current.set(k, el);
                          else rowRefs.current.delete(k);
                        }}
                        onClick={() => pickModel(m.name, m.provider)}
                        // The box width is capped, so a long id truncates —
                        // hover is where the full one lives.
                        title={m.name}
                        onMouseEnter={
                          drillsDown
                            ? () => {
                                cancelClose();
                                setPending({ kind: "accounts", name: m.name, provider: m.provider });
                              }
                            : undefined
                        }
                        onMouseLeave={drillsDown ? scheduleClose : undefined}
                        className={cn(
                          "flex w-full items-center justify-between pl-5 pr-3 py-1.5 text-xs font-medium transition-colors",
                          isActive ? menuItemSelected : menuItemHover,
                        )}
                      >
                        <span className="flex items-center gap-1 min-w-0">
                          {/* Row shows a model, so the mark resolves from the model
                              name first (same rule as the trigger button) — a
                              custom gateway serving several vendors gets a
                              distinct mark per row instead of one wrong mark for
                              all of them. */}
                          <ProviderLogo providerId={m.provider} modelId={m.name} size={12} />
                          <span className="font-medium truncate">
                            {/* Strip provider prefix from model name if format is provider/model and model is longer */}
                            {(() => {
                              if (!m.name.includes('/')) return m.name;
                              const parts = m.name.split('/');
                              const prefix = parts[0];
                              const modelName = parts.slice(1).join('/');
                              // Only strip if model name is longer than prefix (avoid stripping model/provider)
                              return modelName.length > prefix.length ? modelName : m.name;
                            })()}
                          </span>
                          <span className="flex items-center gap-0.5 ml-2">
                            {m.tool_call && <Wrench size={10} className="text-text-tertiary" />}
                            {m.reasoning && <Brain size={10} className="text-purple-400" />}
                            {m.input_modalities?.includes('image') && <Image size={10} className="text-info" />}
                            {/* ADR-103 D11 position 2 — the `R` letter badge.
                                A letter has no meaning for a screen reader, so
                                it always carries title + aria-label. The badge
                                is read-only: switching protocol goes through
                                the per-model dropdown (D11 MUST NOT). */}
                            {(() => {
                              // `m` is structurally typed by
                              // `groupModelsByProvider`; hand the four protocol
                              // fields over explicitly.
                              const badge = deriveProtocolBadge({
                                shape: (m as Partial<ModelEntry>).shape,
                                protocol_selected: (m as Partial<ModelEntry>).protocol_selected,
                                protocol_active: (m as Partial<ModelEntry>).protocol_active,
                                protocol_probe: (m as Partial<ModelEntry>).protocol_probe,
                              });
                              if (!showsResponsesMark(badge)) return null;
                              const stripped = strippedFieldsText(badge);
                              const label =
                                badge.kind === "verified"
                                  ? t("harness.probeVerifiedTip")
                                  : badge.kind === "degraded"
                                    ? stripped
                                      ? t("harness.probeDegradedTipFields", {
                                          fields: stripped,
                                        })
                                      : t("harness.probeDegradedTip")
                                    : t("harness.probeDeclaredTip");
                              return (
                                <span
                                  role="img"
                                  // A bare letter is meaningless to a screen
                                  // reader (D11 accessibility rule).
                                  aria-label={t("chatPanel.modelTagResponses")}
                                  title={label}
                                  className={
                                    badge.kind === "declared"
                                      ? "pl-0.5 text-9 font-semibold text-text-tertiary"
                                      : "pl-0.5 text-9 font-semibold text-text-secondary"
                                  }
                                >
                                  R
                                  {badge.kind === "degraded" && (
                                    <span
                                      aria-hidden="true"
                                      className="ml-0.5 inline-block h-1 w-1 rounded-full bg-warning-solid align-middle"
                                    />
                                  )}
                                </span>
                              );
                            })()}
                          </span>
                        </span>
                        {/* Trailing cluster. The check box is a fixed w-3 slot
                            whenever a chevron is possible, so every drill-down
                            row's chevron lands on the same `pr-3` baseline
                            whether or not the check inside it is filled —
                            otherwise the active row's chevron shifts left. */}
                        <span className="ml-2 flex shrink-0 items-center gap-1">
                          {(isActive || drillsDown) && (
                            <span className="flex w-3 shrink-0 justify-end">
                              {isActive && <Check size={12} className="text-[var(--color-accent)]" />}
                            </span>
                          )}
                          {drillsDown && <ChevronRight size={12} className="text-text-tertiary" />}
                        </span>
                      </button>
                    );
                  })}
                </div>
              ))
            )}
          </OverlayScrollbar>

          {/* Divider */}
          <div className="border-t border-border-divider" />

          {/* Reasoning depth — a slider on ONE level, in the footer above "Add Model", where it
              always lived: it configures the model picked in the list above, so
              it reads as an action on the current pick. A slider replaces the
              old second-level list (a whole panel swap for four to seven
              options, with the current depth hidden behind one more click); the
              native range input carries the keyboard and screen-reader shape,
              the pill track, dots and thumb are its painting. */}
          {effort != null && onEffortChange && effortOptions.length > 0 && (
            <div className="px-3 pt-2 pb-2">
              <div className="flex items-baseline justify-between gap-2">
                <span className="text-10 text-text-tertiary">
                  {t("chatPanel.reasoningMenuTitle")}
                </span>
                <span className="text-10 font-medium text-text">{shownEffort?.label}</span>
              </div>
              <div className="relative mt-1.5 h-5 overflow-hidden rounded-full bg-surface">
                {/* Fill carries the thumb: it runs past the thumb's centre by the
                    thumb's radius + a hair, so the thumb sits INSIDE the capsule
                    instead of straddling its edge. The dots mark the levels the
                    model declares, so a drag snaps to one of them. */}
                <div
                  className="absolute inset-y-0 left-0 rounded-full bg-text"
                  style={{ width: `calc(${effortPct}% + 9px)` }}
                />
                <div className="absolute inset-0 flex items-center">
                  {effortOptions.map((opt, i) => (
                    <span key={opt.value} className="flex flex-1 justify-center">
                      <span
                        className={cn(
                          "h-1 w-1 rounded-full",
                          i <= effortIdx ? "bg-modal-surface/70" : "bg-text/25",
                        )}
                      />
                    </span>
                  ))}
                </div>
                <span
                  className="absolute top-1 bottom-1 rounded-full bg-modal-surface"
                  style={{
                    left: `${effortPct}%`,
                    transform: "translateX(-50%)",
                    aspectRatio: "1",
                  }}
                />
                <input
                  type="range"
                  min={0}
                  max={effortOptions.length - 1}
                  step={1}
                  value={effortIdx}
                  aria-label={t("chatPanel.reasoningMenuTitle")}
                  aria-valuetext={shownEffort?.label}
                  onChange={(e) => setDraftEffort(Number(e.target.value))}
                  // Committed on release, not per step: dragging across the
                  // track must not write a config per level it passes.
                  onPointerUp={(e) => commitEffort(Number((e.target as HTMLInputElement).value))}
                  onKeyUp={(e) => commitEffort(Number((e.target as HTMLInputElement).value))}
                  className="absolute inset-0 h-full w-full cursor-pointer appearance-none bg-transparent opacity-0"
                />
              </div>
            </div>
          )}
          {/* Add Models button — same style as Install Agent */}
          <button
            type="button"
            onClick={() => {
              setShowAddDialog(true);
              closeMenu();
            }}
            className="mx-3 mt-2 mb-2.5 flex w-[calc(100%-1.5rem)] items-center justify-center gap-1.5 rounded-md bg-surface px-3 py-[var(--ui-btn-py)] text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text  dark:hover:bg-[var(--color-accent)]/15"
          >
            <Plus className="h-3.5 w-3.5" />
            {t("chatPanel.addModel")}
          </button>
        </div>

        {/* Account fly-out — the keys of the multi-key model the user drilled
            into. Anchored to the same `bottom-full` baseline as the main panel
            so the two top edges align without manual offset. Rendered as a
            sibling (not a child) so the main panel's `overflow-hidden` doesn't
            clip it. No back button: the main panel stays visible and hovering
            another multi-key row swaps this fly-out. */}
        {pending?.kind === "accounts" && (
          <div
            ref={flyoutRef}
            onMouseEnter={cancelClose}
            onMouseLeave={scheduleClose}
            className="dialog-radius fixed z-50 overflow-hidden rounded-md border shadow-lg border-border-outer bg-modal-surface dark:border-border-outer"
            style={{
              top: flyoutPos?.top ?? 0,
              left: flyoutPos?.left ?? 0,
              width: "200px",
              visibility: flyoutPos ? "visible" : "hidden",
            }}
          >
            <OverlayScrollbar maxHeight={420} className="py-1.5">
              {visibleAccounts.length === 0 ? (
                <div className="px-3 py-2 text-xs text-text-tertiary">{t("chatPanel.modelMenuNoMatch")}</div>
              ) : (
                visibleAccounts.map((a) => {
                  const isActive =
                    a.accountId === currentAccountId &&
                    pending.name === currentModel &&
                    pending.provider === currentProvider;
                  const isLastUsed = lastUsedAccount(pending.provider) === a.accountId;
                  return (
                    <button
                      key={a.accountId}
                      type="button"
                      onClick={() => pickAccount(a.accountId)}
                        className={cn(
                          "flex w-full items-center justify-between px-3 py-1.5 text-xs font-medium transition-colors",
                          isActive ? menuItemSelected : menuItemHover,
                        )}
                      >
                        <span className="flex min-w-0 items-center gap-1">
                          <span className="truncate font-medium">{a.alias}</span>
                        {isLastUsed && !isActive && (
                          <span
                            title={t("chatPanel.modelMenuLastUsed")}
                            aria-label={t("chatPanel.modelMenuLastUsed")}
                            className="inline-flex shrink-0 items-center text-[var(--color-accent)]"
                          >
                            <Clock size={10} />
                          </span>
                        )}
                      </span>
                      <span className="ml-2 flex shrink-0 items-center gap-1">
                        <span className="text-10 text-text-tertiary">{a.preview}</span>
                        {isActive && <Check size={12} />}
                      </span>
                    </button>
                  );
                })
              )}
            </OverlayScrollbar>
          </div>
        )}
        </>,
        document.body,
      )}

      {/* Add Provider Flow */}
      <AddProviderFlow
        open={showAddDialog}
        onClose={() => setShowAddDialog(false)}
        onSuccess={() => {
          window.dispatchEvent(new Event('models-added'));
        }}
      />
    </ToolbarDropdownTrigger>
    </div>
  );
}
