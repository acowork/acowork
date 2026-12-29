import { useState, useRef, useEffect, useLayoutEffect, useCallback } from "react";
import { createPortal } from "react-dom";
import { Minimize2, Pencil, Square, X } from "lucide-react";
import { CircularProgressIcon } from "./CircularProgressIcon";
import { computeDropdownPlacement, DROPDOWN_EDGE_GAP } from "../../lib/dropdownPosition";
import { useChatStore } from "../../stores/chatStore";
import { useAgentStore } from "../../stores/agentStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { useTranslation } from "../../i18n/useTranslation";
import { fetchProviderModels } from "../../lib/gateway-api";
import {
  computeContextUsageBreakdown,
  formatDetailedPercent,
  type ContextUsageCategoryKey,
} from "../../lib/contextUsageBreakdown";
import { cn } from "../../lib/utils";
import { getProcessingPhase } from "../../lib/types";
import { computeCacheHitStats, formatCacheHitRate, hasCacheData } from "../../lib/cacheHitRate";
import { COMPRESS_SUMMARY } from "../../lib/session-control";
import { useSessionReadOnly } from "../../lib/session-write-access";
import { toolbarIconButton } from "../../lib/ui-styles";

// ADR-074: the editor mirrors the backend `is_valid_context_window`
// bounds (CONTEXT_WINDOW_FLOOR..=CEILING) so out-of-range input is
// caught client-side before the PUT 400. Input is entered in K units
// (×1000 → absolute tokens), matching the UI's token formatting.
const WINDOW_FLOOR = 8_192;
const WINDOW_CEILING = 4_194_304;
const WINDOW_PRESETS = [200_000, 250_000, 300_000, 500_000];

const CATEGORY_META: Record<ContextUsageCategoryKey, { labelKey: string; color: string }> = {
  // Five accent presets, ordered to maximize hue separation between adjacent
  // segments (min 54°, vs 14° if the pink/rose and orange/amber pairs sit
  // next to each other). Hues: violet 258, rose 350, orange 24, amber 38.
  system: { labelKey: "contextUsage.categories.systemPrompt", color: "#f43f5e" },
  tools: { labelKey: "contextUsage.categories.tools", color: "#8b5cf6" },
  messages: { labelKey: "contextUsage.categories.messages", color: "#f97316" },
  connectors: { labelKey: "contextUsage.categories.connectors", color: "#ec4899" },
  skills: { labelKey: "contextUsage.categories.skills", color: "#f59e0b" },
};



export function ContextUsageIcon({
  agentId,
  sessionId,
  refreshOnOpen = false,
  trigger = "hover",
  buttonClassName,
  /** ADR-135 D24: chat host sessions never LLM-summarize. Compress is still
   *  offered — it folds prior-round tool results then shifts the window to
   *  ≤10% (sync; no cancel). The window pencil stays execute-only (no
   *  session-config write path for the subagent host yet). */
  role = "execute",
}: {
  agentId: string;
  sessionId: string;
  /** Pull `fetchSessionState` on every open transition. The ring needs no
   *  pull to be live: the Desktop holds a wildcard MQTT subscription to
   *  `acowork/agents/+/sessions/+/state` (retained), and the Runtime only
   *  publishes it ON state change — so a RUNNING session's ring updates in
   *  real time (coalesced behind a ~3s relay), while an idle or never-opened
   *  session costs zero traffic and is covered by the retained snapshot at
   *  connect. This pull exists only to close the ≤3s coalescing gap at the
   *  moment the human clicks the popover open. */
  refreshOnOpen?: boolean;
  /** How the popover is summoned. "hover" is the exec composer's grammar
   *  (the ring sits in a static strip; the popover anchors above it).
   *  "click" is the Chat block's: hover-open there was too jumpy for a
   *  control sitting mid-transcript, and the popover must be portalled —
   *  the block lives inside a scroll container that hard-crops an
   *  absolutely-positioned panel. */
  trigger?: "hover" | "click";
  /** Trigger style override — the block's action row uses its own 24px
   *  round cluster instead of `toolbarIconButton`. */
  buttonClassName?: string;
  role?: "execute" | "chat";
}) {
  const isChatRole = role === "chat";
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const popoverRef = useRef<HTMLDivElement>(null);
  const wrapperRef = useRef<HTMLDivElement>(null);
  const closeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  // Click-mode placement: the panel is portalled to `document.body` with
  // `position: fixed` because the Chat block's row lives inside a scroll
  // container that HARD-CROPS an absolutely-positioned panel (same failure
  // `WorkspaceSelector` documents). Null until measured — the panel paints
  // `invisible` for that frame so it never flashes at (0,0).
  const [menuPos, setMenuPos] = useState<{ top: number; left: number } | null>(null);

  const contextUsage = useChatStore((s) => s.agentStates[agentId]?.sessionStates[sessionId]?.contextUsage ?? null);
  const isCompacting = useChatStore((s) => s.agentStates[agentId]?.sessionStates[sessionId]?.isCompacting ?? false);
  const sessionStatus = useChatStore((s) => s.agentStates[agentId]?.sessionStates[sessionId]?.sessionStatus ?? null);
  // ADR-066: prompt-cache hit ratio is provider-specific (denominator
  // differs between Anthropic Messages and OpenAI Chat Completions).
  // We read `provider` from the per-session chatStore so the helper
  // can pick the right formula; falls back to null (= hide) for
  // providers that don't surface cache accounting (ollama, etc.).
  const sessionProvider = useChatStore((s) => s.agentStates[agentId]?.sessionStates[sessionId]?.provider ?? null);
  // Debug-mode gate for the per-turn cache-hit comparison row below.
  // Mirrors AppLayout's `isDebugMode` (`debug_state === "enabled"` and
  // `running`), so the extra diagnostic row appears exactly when the
  // Debug Panel is live — and disappears when DevMode is torn down.
  const agentDebugEnabled = useAgentStore(
    (s) => s.agents[agentId]?.meta?.debug_state === "enabled" && !!s.agents[agentId]?.meta?.alive,
  );
  const sendCompressAction = useChatStore((s) => s.sendCompressAction);
  const cancelCompressAction = useChatStore((s) => s.cancelCompressAction);
  // ADR-067: section byte sizes are emitted by the runtime's always-on
  // `process_llm_response_usage` path and live on `contextUsage.sections`
  // alongside the billed totals — no longer dependent on `useDebugStore`
  // (which is gated by DevMode and only fires on the debug snapshot path).
  // The popover is global UI; reading from chatStore ensures the
  // breakdown is populated even when the Debug Panel is closed.
  // External / ACP runtimes only report aggregate used/size — no Host
  // ContextBuilder sections — so an empty list must not render five
  // fake 0.0% rows under a non-zero header total.
  const sectionList = contextUsage?.sections ?? [];
  const hasSectionBreakdown = sectionList.some(
    (s) => Number.isFinite(s.size_bytes) && s.size_bytes > 0,
  );

  // ADR-066 §6: cache hit rate, provider-aware.  `null` means "no
  // signal" — either the provider doesn't report cache tokens, no LLM
  // call has happened yet, or the denominator would be zero.  We use
  // the session-lifetime (`cumulative`) window here to match the
  // right-hand agent-status panel's session-status block and the
  // bottom status bar — keeping one consistent number for the same
  // session rather than mixing per-turn (volatile) and cumulative
  // (stable) views across surfaces.
  const cacheStats = computeCacheHitStats(
    sessionProvider,
    contextUsage,
    "cumulative",
  );
  const cacheHitRateLabel = formatCacheHitRate(cacheStats.ratio);
  // ADR-066 §6: the real-time (per-turn) view of the last LLM call's
  // cache accounting. Debug-mode-only comparison row — the cumulative
  // row above is the stable session-lifetime signal, the per-turn row
  // exposes the volatile last-call signal for side-by-side testing.
  const perTurnCacheStats = computeCacheHitStats(
    sessionProvider,
    contextUsage,
    "per-turn",
  );
  const perTurnCacheHitRateLabel = formatCacheHitRate(perTurnCacheStats.ratio);

// Open popover on hover (not click), with a small delay before closing.
// In "click" mode (the Chat block) hover does NOTHING — the popover is
// summoned by the button only, because a transcript control that opens on
// pointer-cross is too jumpy (the user's call: "太跳脱了").
  const handleMouseEnter = useCallback(() => {
    if (trigger === "click") return;
    if (closeTimerRef.current) {
      clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
    // Fresh-at-display: a surface that does not stream this session's state
    // pulls the snapshot on the closed→open edge only (never while open), so
    // the numbers shown are the latest without a live subscription.
    setOpen((prev) => {
      if (!prev && refreshOnOpen) {
        void useChatStore.getState().fetchSessionState(agentId, sessionId);
      }
      return true;
    });
  }, [refreshOnOpen, agentId, sessionId, trigger]);

  const handleClickToggle = useCallback(() => {
    if (trigger !== "click") return;
    setOpen((prev) => {
      if (!prev && refreshOnOpen) {
        void useChatStore.getState().fetchSessionState(agentId, sessionId);
      }
      return !prev;
    });
  }, [refreshOnOpen, agentId, sessionId, trigger]);

  const handleMouseLeave = useCallback(() => {
    if (trigger === "click") return;
    closeTimerRef.current = setTimeout(() => setOpen(false), 150);
  }, []);

  // Keep popover open while hovering over it
  const handlePopoverEnter = useCallback(() => {
    if (closeTimerRef.current) {
      clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  }, []);

  useEffect(() => {
    return () => {
      if (closeTimerRef.current) clearTimeout(closeTimerRef.current);
    };
  }, []);

  // ── Click-mode dismissal (the Chat block) ─────────────────────────
  // Outside mousedown + Escape. The panel is portalled to body, so the
  // containment test must check BOTH the wrapper and the panel — testing
  // only the wrapper would close the popover on the first click inside it
  // (the same trap `WorkspaceSelector` documents).
  useEffect(() => {
    if (trigger !== "click" || !open) return;
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (wrapperRef.current?.contains(target) || popoverRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [trigger, open]);

  // ── Click-mode placement ──────────────────────────────────────────
  // Same grammar as `WorkspaceSelector`: portal + `position: fixed` +
  // measurement via `computeDropdownPlacement` (right-anchored, falls back
  // to left-anchored when the menu would cross the viewport's left edge,
  // clamped both ways). Vertical side is chosen here: prefer DOWN — the
  // block's row sits above its own transcript, which is the natural panel
  // body — and flip up only when the menu cannot fit below but can above.
  const computeMenuPos = useCallback(() => {
    const anchorEl = wrapperRef.current;
    const menuEl = popoverRef.current;
    if (!anchorEl || !menuEl) return;
    const r = anchorEl.getBoundingClientRect();
    const mh = menuEl.offsetHeight;
    const mw = menuEl.offsetWidth;
    const direction =
      window.innerHeight - r.bottom >= mh + DROPDOWN_EDGE_GAP ||
      r.top < mh + DROPDOWN_EDGE_GAP
        ? "down"
        : "up";
    const placement = computeDropdownPlacement({
      anchor: { left: r.left, right: r.right, top: r.top, bottom: r.bottom },
      menuWidth: mw,
      menuHeight: mh,
      viewportWidth: window.innerWidth,
      viewportHeight: window.innerHeight,
      direction,
      // The block's row sits on the chat pane's LEFT side: grow rightward,
      // back into the chat area. Right-aligning (the right-panel rule)
      // would push the popover over the agent list.
      align: "left",
    });
    setMenuPos({ top: placement.top, left: placement.left });
  }, []);

  // Measure synchronously before paint, so the panel never shows at (0,0).
  useLayoutEffect(() => {
    if (trigger !== "click") return;
    if (open) computeMenuPos();
    else setMenuPos(null);
  }, [open, trigger, computeMenuPos]);

  // Re-measure while open: the panel's own height changes (the window
  // editor expands), the transcript scrolls under it, and the window
  // resizes. Capture-phase scroll catches the transcript's own container.
  useEffect(() => {
    if (trigger !== "click" || !open) return;
    computeMenuPos();
    const menuEl = popoverRef.current;
    const ro =
      typeof ResizeObserver !== "undefined" && menuEl
        ? new ResizeObserver(() => computeMenuPos())
        : null;
    if (ro && menuEl) ro.observe(menuEl);
    window.addEventListener("resize", computeMenuPos);
    window.addEventListener("scroll", computeMenuPos, true);
    return () => {
      ro?.disconnect();
      window.removeEventListener("resize", computeMenuPos);
      window.removeEventListener("scroll", computeMenuPos, true);
    };
  }, [trigger, open, computeMenuPos]);

  const usagePercent = contextUsage?.usage_percent ?? 0;
  const usageBreakdown = computeContextUsageBreakdown(
    sectionList,
    usagePercent,
  );
  // ADR-049: derive from `getProcessingPhase()` instead of comparing status
  // string literals. The compiler checks exhaustiveness — adding a new
  // non-idle phase will not silently bypass this check.
  const isIdle = getProcessingPhase(sessionStatus) === "idle";
  // ADR-083: execute compress is dual-state (idle → compress / compacting →
  // cancel). Chat compress is sync fold+slide (D24) — start when idle, never
  // cancel (no CompactingStarted on that path).
  const canStart = isIdle && !isCompacting && contextUsage != null;
  const canCancel = !isChatRole && isCompacting;
  // ADR-076: the popover itself is a *read* surface (usage breakdown) and
  // stays openable on a read-only session, but both dual-state actions are
  // session writes — compressing rewrites the model window (chat: in-memory
  // only), and cancelling aborts the owner's in-flight LLM compaction.
  // `canAct` is the single gate; the handlers below re-check defensively.
  const readOnly = useSessionReadOnly(agentId, sessionId);
  const canAct = (canStart || canCancel) && !readOnly;
  const compressLabel = isChatRole
    ? t("contextUsage.compressChatWindow")
    : t("contextUsage.compressSummary");

  const handleCompressSummary = () => {
    if (!canStart || readOnly) return;
    // ADR-076 §决策 4: over HTTP now; COMPRESS_SUMMARY is the
    // `CompressType::SUMMARY` wire value. Chat host reuses the same wire —
    // Runtime's `chat_session` branch runs fold+slide instead of LLM summary.
    sendCompressAction(agentId, sessionId, COMPRESS_SUMMARY);
    setOpen(false);
  };

  const handleCancelCompact = () => {
    if (!canCancel || readOnly) return;
    // 3 = CompressType::CANCEL (ADR-083). The Runtime aborts the
    // distillation call and leaves history untouched.
    cancelCompressAction(agentId, sessionId);
    setOpen(false);
  };

  // ── ADR-074: per-session context window editor ───────────────────
  const sessionContextWindow = useChatStore(
    (s) => s.agentStates[agentId]?.sessionStates[sessionId]?.sessionContextWindow ?? null,
  );
  const activeModel = useChatStore(
    (s) => s.agentStates[agentId]?.sessionStates[sessionId]?.model ?? null,
  );
  const setSessionContextWindow = useChatStore((s) => s.setSessionContextWindow);

  const [editingWindow, setEditingWindow] = useState(false);
  const [windowDraft, setWindowDraft] = useState<string>("");
  const [windowError, setWindowError] = useState<string | null>(null);
  // Model window (for the "实际生效 = min(设定值, 模型窗口)" hint). Fetched
  // lazily once from the provider models API; `null` = unknown → hint off.
  const [modelWindow, setModelWindow] = useState<number | null>(null);
  const modelWindowFetched = useRef(false);

  const openWindowEditor = useCallback(() => {
    // Existing override → prefill in K units; no override → leave empty
    // with the placeholder showing the current effective total (ADR-074
    // §5.3 — the editor never introduces a second data source).
    setWindowDraft(sessionContextWindow != null ? String(sessionContextWindow / 1000) : "");
    setWindowError(null);
    setEditingWindow(true);
    if (!modelWindowFetched.current && sessionProvider && activeModel) {
      modelWindowFetched.current = true;
      fetchProviderModels(sessionProvider)
        .then((resp) => {
          const m = resp.models.find((mm) => mm.id === activeModel);
          if (m?.context_window) setModelWindow(m.context_window);
        })
        .catch(() => {
          // Unknown model window → hint stays off; the runtime still
          // caps at min(setting, model window).
        });
    }
  }, [sessionContextWindow, sessionProvider, activeModel]);

  const saveWindow = useCallback(() => {
    const trimmed = windowDraft.trim();
    if (trimmed === "") {
      // Empty input on save = don't send the field = don't write an
      // override (inheriting value must never be pinned as an override).
      setEditingWindow(false);
      return;
    }
    const abs = Math.round(parseFloat(trimmed) * 1000);
    if (!Number.isFinite(abs) || abs < WINDOW_FLOOR || abs > WINDOW_CEILING) {
      setWindowError(t("contextUsage.windowRangeError", {
        floor: WINDOW_FLOOR / 1000,
        ceiling: WINDOW_CEILING / 1000,
      }));
      return;
    }
    setWindowError(null);
    setSessionContextWindow(abs, agentId);
    setEditingWindow(false);
  }, [windowDraft, agentId, setSessionContextWindow, t]);

  // "实际生效 = min(设定值, 模型窗口)" hint, live while typing: shown
  // when the draft would be capped by the model window (the runtime
  // min's against the model window and never clamps the setting itself).
  const draftAbs = Number.isFinite(parseFloat(windowDraft))
    ? Math.round(parseFloat(windowDraft) * 1000)
    : null;
  const draftExceedsModel =
    editingWindow && draftAbs != null && modelWindow != null && draftAbs > modelWindow;

  // Same precision contract as `formatTokenCount` in `RightPanel.tsx`:
  // 2 decimals for M (= 10K granularity), 1 decimal for K.  Kept in
  // sync because the two values rendered side by side (e.g.
  // `2.71M / 2.78M` for cache vs. input) must speak the same
  // precision — otherwise a "2.7M vs 2.8M" pair would read as a
  // tie when the actual gap is 70K.
  const formatTokens = (n: number | undefined): string => {
    if (n == null) return "\u2014";
    if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
    if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
    return String(n);
  };

  return (
    <div
      ref={wrapperRef}
      className="relative"
      onMouseEnter={handleMouseEnter}
      onMouseLeave={handleMouseLeave}
    >
      {/* Icon button — shared right-cluster token so the hover rectangle
          matches the visibility / attachment / send buttons exactly. */}
      <button
        className={buttonClassName ?? toolbarIconButton}
        aria-label={t("contextUsage.ariaLabel")}
        aria-expanded={open}
        onClick={handleClickToggle}
      >
        {isCompacting ? (
          <span className="h-4 w-4 flex items-center justify-center">
            <span className="h-3 w-3 rounded-full border-2 border-[var(--color-accent)] border-t-transparent animate-spin" />
          </span>
        ) : (
          <CircularProgressIcon usagePercent={usagePercent} />
        )}
      </button>

      {/* Detailed usage popover. Sized and styled to match the sibling
          ModelMenu / ComposerPlusMenu / SessionPanel dropdowns above the input
          toolbar (w-80, rounded-md, bg-modal-surface, zinc borders).
          The five-category list and stacked progress bar come from the
          latest debug context snapshot (see ADR-066). */}
      {open && (() => {
        const panel = (
        <div
          ref={popoverRef}
          role="dialog"
          aria-label={t("contextUsage.title")}
          onMouseEnter={trigger === "hover" ? handlePopoverEnter : undefined}
          onMouseLeave={trigger === "hover" ? handleMouseLeave : undefined}
          // ponytail: cap is viewport-bound so the editor expands naturally
          // without a scrollbar; the previous 460px ceiling was too low once
          // the inline window editor + presets + breakdown all rendered.
          className={cn(
            "w-72 max-h-[calc(100vh-32px)] select-none overflow-y-auto overscroll-contain rounded-md border border-border-outer bg-modal-surface text-text-secondary shadow-lg",
            trigger === "hover"
              ? "absolute bottom-full right-0 z-50 mb-2"
              : cn("z-[100]", menuPos ? "visible" : "invisible"),
          )}
          style={
            trigger === "click"
              ? { position: "fixed", top: menuPos?.top ?? 0, left: menuPos?.left ?? 0 }
              : undefined
          }
        >
          <div className="flex items-center justify-between px-3 pt-2.5">
            <h2 className="text-sm font-normal text-text-secondary ">
              {t("contextUsage.title")}
            </h2>
            <div className="flex items-center gap-1">
              <button
                type="button"
                onClick={() => {
                  setOpen(false);
                  // The Status page of the agent-panels dialog carries the
                  // session / agent figures in full.
                  useLayoutStore.getState().setActivePanelTab("status");
                  useLayoutStore.getState().setPanelsDialogOpen(true);
                }}
                title={t("agentSetup.sectionDetails")}
                className="rounded px-1.5 py-0.5 text-11 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary dark:hover:bg-[var(--color-accent)]/15"
              >
                {t("agentSetup.sectionDetails")}
              </button>
              <button
                type="button"
                onClick={() => setOpen(false)}
                aria-label={t("contextUsage.close")}
                title={t("contextUsage.close")}
                className="rounded p-1 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary  dark:hover:bg-[var(--color-accent)]/15"
              >
                <X size={14} strokeWidth={2.25} />
              </button>
            </div>
          </div>

          <div className="px-3 pt-2 pb-3">
            <div className="flex items-center gap-2 whitespace-nowrap">
              <span className="text-[clamp(1.125rem,4.5vw,1.375rem)] font-medium leading-none tracking-[-0.01em] text-text-secondary tabular-nums ">
                {formatDetailedPercent(usagePercent)}%
              </span>
              <span className="text-xs text-text-tertiary ">
                {t("contextUsage.used")} {" "}
                <span className="font-mono text-text-secondary ">
                  {formatTokens(contextUsage?.total_tokens ?? 0)}
                </span>
                <span className="text-text-tertiary "> / </span>
                <span className="font-mono text-text-secondary ">
                  {formatTokens(contextUsage?.context_window ?? 0)}
                </span>
              </span>
              {/* ADR-074: per-session window editor entry. Chat host: hidden
                  (no subagent session-config write path yet). */}
              {!isChatRole && (
                <button
                  type="button"
                  onClick={openWindowEditor}
                  disabled={readOnly}
                  aria-label={t("contextUsage.editWindow")}
                  title={readOnly ? t("chatPanel.readOnlySession") : t("contextUsage.editWindow")}
                  className="ml-1 rounded p-0.5 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary disabled:cursor-not-allowed disabled:opacity-50 disabled:hover:bg-transparent  dark:hover:bg-[var(--color-accent)]/15"
                >
                  <Pencil size={11} strokeWidth={2.25} />
                </button>
              )}
            </div>

            {/* ADR-074: per-session window editor (inline, same popover). */}
            {editingWindow && (
              <div className="mt-2.5 rounded-md border border-border-outer p-2">
                <div className="flex items-center gap-1.5">
                  <input
                    type="number"
                    min={WINDOW_FLOOR / 1000}
                    step="any"
                    value={windowDraft}
                    onChange={(e) => {
                      setWindowDraft(e.target.value);
                      setWindowError(null);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") saveWindow();
                      if (e.key === "Escape") setEditingWindow(false);
                    }}
                    placeholder={formatTokens(contextUsage?.context_window ?? 0)}
                    aria-label={t("contextUsage.editWindow")}
                    className="w-full min-w-0 rounded border border-input-border bg-input-bg px-1.5 py-1 text-xs tabular-nums text-text-secondary outline-none focus:border-indigo-400 "
                  />
                  <span className="shrink-0 text-10 text-text-tertiary">{t("contextUsage.windowUnitK")}</span>
                </div>
                <div className="mt-1.5 flex flex-wrap gap-1">
                  {WINDOW_PRESETS.map((preset) => (
                    <button
                      key={preset}
                      type="button"
                      onClick={() => {
                        setWindowDraft(String(preset / 1000));
                        setWindowError(null);
                      }}
                      className={cn(
                        "rounded border border-border-outer px-1.5 py-0.5 text-10 text-text-secondary transition-colors",
                        // Hover was a hardcoded indigo BORDER (not even the
                        // accent token) — now the shared accent wash, same as
                        // every other button.
                        "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                        "dark:border-zinc-700",
                      )}
                    >
                      {preset / 1000}K
                    </button>
                  ))}
                </div>
                {draftExceedsModel && (
                  <p className="mt-1.5 text-10 leading-snug text-warning">
                    {t("contextUsage.windowEffectiveHint", { setting: formatTokens(draftAbs ?? 0), model: formatTokens(modelWindow ?? 0) })}
                  </p>
                )}
                {windowError != null && (
                  <p className="mt-1.5 text-10 leading-snug text-danger-text">{windowError}</p>
                )}
                <div className="mt-2 flex items-center gap-1.5">
                  <button
                    type="button"
                    onClick={saveWindow}
                    disabled={readOnly}
                    className="rounded bg-accent-strong px-2 py-1 text-11 font-medium text-white transition-[filter] hover:brightness-90 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {t("contextUsage.save")}
                  </button>
                  <button
                    type="button"
                    onClick={() => setEditingWindow(false)}
                    className="rounded px-2 py-1 text-11 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
                  >
                    {t("contextUsage.cancel")}
                  </button>
                </div>
              </div>
            )}

            <div
              className="mt-3 flex h-2 overflow-hidden rounded-full bg-surface-hover"
              role="progressbar"
              aria-label={t("contextUsage.usageBarLabel")}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={Math.floor(usagePercent)}
            >
              {hasSectionBreakdown ? (
                usageBreakdown.map((category) => {
                  if (category.percentage <= 0) return null;
                  const meta = CATEGORY_META[category.key];
                  return (
                    <span
                      key={category.key}
                      className="h-full transition-[width] duration-300"
                      style={{ width: `${category.percentage}%`, backgroundColor: meta.color }}
                    />
                  );
                })
              ) : usagePercent > 0 ? (
                // Aggregate-only usage (external ACP): single fill matching
                // the header total — no invented category split.
                <span
                  className="h-full transition-[width] duration-300"
                  style={{
                    width: `${Math.min(100, Math.max(0, usagePercent))}%`,
                    backgroundColor: CATEGORY_META.messages.color,
                  }}
                />
              ) : null}
            </div>
          </div>

          {hasSectionBreakdown ? (
            <div className="px-3 py-1">
              {usageBreakdown.map((category) => {
                const meta = CATEGORY_META[category.key];
                return (
                  <div
                    key={category.key}
                    className="flex min-h-7 items-center gap-2 px-1 text-xs"
                    title={t(meta.labelKey)}
                  >
                    <span
                      className="h-2 w-2 shrink-0 rounded-full"
                      style={{ backgroundColor: meta.color }}
                    />
                    <span className="font-normal text-text-secondary ">
                      {t(meta.labelKey)}
                    </span>
                    <span className="ml-auto font-mono tabular-nums text-text-secondary ">
                      {category.percentage.toFixed(1)}%
                    </span>
                  </div>
                );
              })}
            </div>
          ) : null}

          {hasCacheData(contextUsage, "cumulative") ? (
            <>
              <div className="border-t border-border-divider" />
              <div className="px-3 pt-2 pb-3">
                <div className="text-sm font-normal text-text-secondary ">
                  {t("contextUsage.cacheHitLabel")}
                </div>
                <div className="mt-1 flex items-baseline gap-2 whitespace-nowrap">
                  <span className="text-[clamp(1.125rem,4.5vw,1.375rem)] font-medium leading-none tracking-[-0.01em] tabular-nums text-text-secondary ">
                    {cacheHitRateLabel ?? "\u2014"}
                  </span>
                  <span className="text-xs text-text-tertiary ">
                    {t("contextUsage.cached")}{" "}
                    <span className="font-mono text-text-secondary ">
                      {formatTokens(cacheStats.numerator)}
                    </span>
                    <span className="text-text-tertiary "> / </span>
                    <span className="font-mono text-text-secondary ">
                      {formatTokens(cacheStats.denominator)}
                    </span>
                  </span>
                </div>
              </div>
            </>
          ) : null}

          {agentDebugEnabled && hasCacheData(contextUsage, "per-turn") ? (
            <>
              <div className="border-t border-border-divider" />
              <div className="px-3 pt-2 pb-3">
                <div className="text-sm font-normal text-text-secondary ">
                  {t("contextUsage.cacheHitPerTurnLabel")}
                </div>
                <div className="mt-1 flex items-baseline gap-2 whitespace-nowrap">
                  <span className="text-[clamp(1.125rem,4.5vw,1.375rem)] font-semibold leading-none tracking-[-0.01em] tabular-nums text-text-secondary ">
                    {perTurnCacheHitRateLabel ?? "\u2014"}
                  </span>
                  <span className="text-xs text-text-tertiary ">
                    {t("contextUsage.cached")}{" "}
                    <span className="font-mono text-text-secondary ">
                      {formatTokens(perTurnCacheStats.numerator)}
                    </span>
                    <span className="text-text-tertiary "> / </span>
                    <span className="font-mono text-text-secondary ">
                      {formatTokens(perTurnCacheStats.denominator)}
                    </span>
                  </span>
                </div>
              </div>
            </>
          ) : null}

          <div className="border-t border-border-divider" />
          {/* Execute: dual-state compress / cancel (ADR-083). Chat: sync
              fold+slide start only (ADR-135 D24) — same wire, different Runtime
              branch; no cancel affordance. */}
          <button
            onClick={
              !isChatRole && isCompacting
                ? handleCancelCompact
                : handleCompressSummary
            }
            disabled={!canAct}
            aria-label={
              !isChatRole && isCompacting
                ? t("contextUsage.cancelCompact")
                : compressLabel
            }
            className={cn(
              "mx-3 mb-2.5 mt-2 flex w-[calc(100%-1.5rem)] items-center justify-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-colors",
              !isChatRole && isCompacting
                ? "bg-[var(--color-accent)]/10 text-[var(--color-accent)] hover:bg-[var(--color-accent)]/20"
                : "bg-surface text-text-secondary hover:bg-[var(--color-accent)]/10 hover:text-text dark:hover:bg-[var(--color-accent)]/15",
              "disabled:cursor-not-allowed disabled:opacity-40",
            )}
          >
            {!isChatRole && isCompacting ? (
              <>
                <Square size={14} fill="currentColor" />
                {t("contextUsage.cancelCompact")}
              </>
            ) : (
              <>
                <Minimize2 size={14} />
                {compressLabel}
              </>
            )}
          </button>
        </div>
        );
        return trigger === "click" ? createPortal(panel, document.body) : panel;
      })()}
    </div>
  );
}
