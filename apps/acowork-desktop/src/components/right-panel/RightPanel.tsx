import { paneGutterClass, paneResizeHandleClass, paneResizeHitClass } from "../layout/layoutGeometry";
import { useState, useEffect, useRef, useCallback } from "react";
import { useShallow } from "zustand/react/shallow";
import { useTranslation } from "../../i18n/useTranslation";
import { useChatStore } from "../../stores/chatStore";
import { useAgentStore } from "../../stores/agentStore";
import type {
  ChatMessage,
  ContextUsageInfo,
  ProviderAccount,
  SessionStatus,
  TokenUsage,
} from "../../lib/types";
import { getProcessingPhase } from "../../lib/types";
import { cn, formatPercent } from "../../lib/utils";
import { log } from "../../lib/logger";
import { computeCacheHitStats, formatCacheHitRate, hasCacheData, getCacheProtocol } from "../../lib/cacheHitRate";
import { AgentSetupTab } from "./AgentSetupTab";
import { AgentTasksPanel } from "../../views/pm/AgentTasksPanel";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { MemoryPanel } from "../memory/MemoryPanel";
import { WorkspaceExplorer } from "../workspace/WorkspaceExplorer";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { CapsuleSegmented } from "../common/CapsuleSegmented";
import {
  SettingsBlock,
  SettingsSection,
} from "../settings/SettingsSection";
import { getGatewayUrl } from "../../lib/config";
import { ModelTokenDonut } from "./ModelTokenDonut";
import { fetchAgentTokenStats, computeAgentTotals, formatTokenStatCost } from "../../lib/tokenStats";
import { fetchChatUsage, type ChatUsageSummary } from "../../lib/chatUsage";
import { useChatSessionStore } from "../../stores/chatSessionStore";
import {
  fetchSubagentSessionStatus,
  parseCapsuleKey,
  subagentDisplayLabel,
  useSubagentCapsuleStore,
  type SubagentCapsule,
  type SubagentSessionStatusResponse,
} from "../../stores/subagentCapsuleStore";
import { useLayoutStore, type PanelTab, isSetupSection } from "../../stores/layoutStore";
import type { TokenStatsResponse } from "../../lib/types";

/** Stable empty for Setup-type instance list — never allocate a fresh `[]`. */
const EMPTY_SUBAGENT_INSTANCES: SubagentCapsule[] = [];

interface RightPanelProps {
  /** Pane width for a pinned instance; overlay / embedded fill their host. */
  width?: number;
  onResizeStart?: (e: React.MouseEvent) => void;
  activeTab: PanelTab;
  onTabChange: (tab: PanelTab) => void;
  /**
   * Rendered inside the hover drawer instead of the pinned layout slot. The
   * drawer owns the geometry (position, width, the slide), so the panel must
   * fill it and must NOT bring its own layout furniture: the `ml-0.5` gutter
   * and the left-edge resize handle both belong to a pane that is a flex
   * child of the row, and a handle on an overlay would let you resize a
   * panel that has no width of its own.
   */
  overlay?: boolean;
  /**
   * Which panels this instance renders (default: all of them). The pinned
   * pane passes `PINNED_PANEL_TABS` (workspace only) and the agent-panels
   * dialog passes `panelsDialogTabs(...)`, so the two surfaces split the tab
   * set instead of each keeping its own copy of the bodies.
   */
  tabs?: readonly PanelTab[];
  /**
   * Rendered inside `AgentPanelsDialog`: the host owns the surface, the
   * section title and the nav, so this instance brings neither a capsule nor
   * a tab strip and just fills the slot it is given.
   */
  embedded?: boolean;
}

// Stable empty array reference to avoid Zustand selector infinite loop
const EMPTY_MESSAGES: ChatMessage[] = [];

// Monaco-style top-edge shadow for the right panel: the tab content area
// shows a soft gradient under the title bar's hairline whenever the active
// tab's primary scroll container is scrolled away from the very top. Dead-
// zone threshold keeps the shadow from flickering on tiny scrollTop jitter.
const RIGHT_PANEL_TOP_SHADOW_THRESHOLD_PX = 4;

const ALL_PANEL_TABS: readonly PanelTab[] = [
  "workspace",
  "setup",
  "status",
  "memory",
  "tasks",
];

export function RightPanel({ width = 0, onResizeStart, activeTab, onTabChange, overlay = false, tabs, embedded = false }: RightPanelProps) {
  // The tab actually rendered: a store tab this instance does not carry (e.g.
  // `setup` remembered from before the dialog existed) falls back to the first
  // one it does, so no surface can render an empty body.
  const allowedTabs = tabs ?? ALL_PANEL_TABS;
  const tab: PanelTab = allowedTabs.includes(activeTab) ? activeTab : (allowedTabs[0] ?? "workspace");
  const { selectedAgentId } = useAgentStore();
  const selectedAgent = useAgentStore((s) => s.selectedAgentId ? s.agents[s.selectedAgentId]?.meta : undefined);
  // ADR-135: when a subagent capsule is active, Session Status binds to the
  // child session (HTTP poll). Agent Status still uses rolled-up token-stats.
  const activeCapsule = useSubagentCapsuleStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agents[selectedAgentId];
    const parsed = parseCapsuleKey(agent?.activeKey);
    if (!agent || !parsed) return null;
    return (
      (agent.byParent[parsed.parentSessionId] ?? []).find(
        (c) =>
          c.name === parsed.name &&
          c.childSessionId === parsed.childSessionId,
      ) ?? null
    );
  });
  const setupTarget = useLayoutStore((s) => s.setupTarget);
  const parentSessionId = useChatStore((s) =>
    selectedAgentId
      ? s.agentStates[selectedAgentId]?.activeSessionId ?? null
      : null,
  );
  // useShallow: `.filter()` would otherwise allocate a new array every store
  // tick and trip useSyncExternalStore into Maximum update depth exceeded.
  const typeInstances: SubagentCapsule[] = useSubagentCapsuleStore(
    useShallow((s) => {
      if (!selectedAgentId || !setupTarget || !parentSessionId) {
        return EMPTY_SUBAGENT_INSTANCES;
      }
      const list = s.agents[selectedAgentId]?.byParent[parentSessionId];
      if (!list?.length) return EMPTY_SUBAGENT_INSTANCES;
      const filtered = list.filter((c) => c.name === setupTarget);
      return filtered.length === 0 ? EMPTY_SUBAGENT_INSTANCES : filtered;
    }),
  );
  const typeInstanceKey = typeInstances
    .map((c) => c.childSessionId)
    .join("|");
  const [childStatus, setChildStatus] = useState<SubagentSessionStatusResponse | null>(null);
  const [typeStatuses, setTypeStatuses] = useState<
    Record<string, SubagentSessionStatusResponse | null>
  >({});
  useEffect(() => {
    if (!selectedAgentId || !activeCapsule || tab !== "status") {
      setChildStatus((prev) => (prev === null ? prev : null));
      return;
    }
    // New capsule identity → drop the previous child's numbers once; a
    // transient miss afterwards keeps the last good page (the readonly view
    // deliberately does the same — one 503 must not blank the whole panel).
    setChildStatus(null);
    let alive = true;
    const pull = () => {
      void fetchSubagentSessionStatus(
        selectedAgentId,
        activeCapsule.name,
        activeCapsule.childSessionId,
      ).then((r) => {
        if (alive) setChildStatus((prev) => r ?? prev);
      });
    };
    pull();
    const iv = window.setInterval(pull, 2000);
    return () => {
      alive = false;
      window.clearInterval(iv);
    };
  }, [selectedAgentId, activeCapsule?.name, activeCapsule?.childSessionId, tab]);

  // Setup target = specialist type: poll every instance under the current
  // parent so Status can list reviewer-01 / reviewer-02 separately.
  useEffect(() => {
    if (
      !selectedAgentId ||
      !setupTarget ||
      tab !== "status" ||
      !typeInstanceKey
    ) {
      setTypeStatuses((prev) =>
        Object.keys(prev).length === 0 ? prev : {},
      );
      return;
    }
    let alive = true;
    const ids = typeInstanceKey.split("|");
    const pull = () => {
      for (const childSessionId of ids) {
        void fetchSubagentSessionStatus(
          selectedAgentId,
          setupTarget,
          childSessionId,
        ).then((r) => {
          if (!alive) return;
          setTypeStatuses((prev) => {
            const nextVal = r ?? prev[childSessionId] ?? null;
            if (prev[childSessionId] === nextVal) return prev;
            return { ...prev, [childSessionId]: nextVal };
          });
        });
      }
    };
    pull();
    const iv = window.setInterval(pull, 2000);
    return () => {
      alive = false;
      window.clearInterval(iv);
    };
  }, [selectedAgentId, setupTarget, tab, typeInstanceKey]);

  const parentTokenUsage = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates[agent.activeSessionId]?.tokenUsage ?? null;
  });
  const parentContextUsage = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates[agent.activeSessionId]?.contextUsage ?? null;
  });
  // Regression t-83afab47: agent-scoped cumulative token totals come
  // exclusively from `contextUsage.agent_total_*`, which every
  // `session_state` / `ChunkEvent::ContextUsage` push carries via the
  // Runtime's `patch_agent_totals` helper. No client-side fallback —
  // when `contextUsage` has not yet reported, the rows render as
  // "—" so the operator can tell "no data yet" apart from "0".
  const parentSessionStatus: SessionStatus | null = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates[agent.activeSessionId]?.sessionStatus ?? null;
  });
  const tokenUsage = activeCapsule ? null : parentTokenUsage;
  const contextUsage = activeCapsule
    ? (childStatus?.context_usage ?? null)
    : parentContextUsage;
  const sessionStatus: SessionStatus | null = activeCapsule
    ? (childStatus?.session_status ?? null)
    : parentSessionStatus;
  // Per-chat ledger view for the Chat surface (plan §4.6 phase two): the
  // router's spend belongs to the Chat session, not to any execution
  // session, so `contextUsage` above never carries it. The Status page
  // shows this card for the bot unconditionally — which surface happens
  // to be in the foreground (`mode`) is not what the ledger is about, and
  // the same bot opened from an exec session has the same chat spend. So
  // read `chatSessionId` off `byAgent` without looking at `mode`; the
  // window's `total` is the invalidation signal — the doorbell refreshes
  // the window on new activity and the ledger re-pulls behind it.
  const chatUsageSessionId = useChatSessionStore((s) =>
    selectedAgentId ? s.byAgent[selectedAgentId]?.chatSessionId ?? null : null,
  );
  const chatWindowTotal = useChatSessionStore((s) =>
    chatUsageSessionId ? s.windows[chatUsageSessionId]?.total ?? 0 : 0,
  );
  const [chatUsage, setChatUsage] = useState<ChatUsageSummary | null>(null);
  useEffect(() => {
    if (!chatUsageSessionId || !selectedAgentId) {
      setChatUsage(null);
      return;
    }
    let alive = true;
    void fetchChatUsage([selectedAgentId], chatUsageSessionId).then((s) => {
      if (alive) setChatUsage(s);
    });
    return () => {
      alive = false;
    };
  }, [chatUsageSessionId, selectedAgentId, chatWindowTotal]);
  const parentSessionModel = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates[agent.activeSessionId]?.model ?? null;
  });
  const parentSessionProvider = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates[agent.activeSessionId]?.provider ?? null;
  });
  const sessionModel = activeCapsule
    ? (childStatus?.model ?? null)
    : parentSessionModel;
  const sessionProvider = activeCapsule
    ? (childStatus?.provider ?? null)
    : parentSessionProvider;
  // Multi-account pick: `providerAccountId` of the currently-active
  // session. ADR-012. The Runtime mirrors this onto the per-session
  // `sessionStates[sid].providerAccountId` field (MQTT session_config +
  // pull-repair from `GET /sessions/{sid}/config`), so this stays in
  // sync as the user switches apikeys from the input-box model menu.
  const sessionProviderAccountId = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates[agent.activeSessionId]?.providerAccountId ?? null;
  });
  // Shared across the desktop — `chatStore.loadAvailableModels` populates
  // this map from `invoke('list_keys')`, triggered by the resident shell
  // (AppLayout: on the Gateway connect edge and the `models-added` signal).
  // Reading here avoids a second IPC roundtrip; the same inventory that
  // feeds the input-box model menu drives what the session-status card
  // displays.
  const providerAccounts = useChatStore((s) => s.providerAccounts);
  // Multi-account alias resolution for the right-panel session-status
  // card. Mirrors the gating the input-box model menu uses
  // (`accounts.length > 1`): only show an alias row when the provider
  // has more than one account — single-account providers don't need the
  // extra row, and showing it would clutter every existing session.
  const sessionProviderAlias = resolveSessionProviderAlias(
    sessionProvider,
    sessionProviderAccountId,
    providerAccounts,
  );
  // ADR-066 §6: only Anthropic-protocol providers surface
  // `cache_creation_input_tokens` (the cache-write counter); OpenAI
  // Chat Completions and OpenAI-compatible providers never do. We use
  // this to gate the agent-total cache-WRITE row in the Agent Status
  // panel below — for OpenAI sessions that value is hard-wired to 0
  // by the Runtime, so showing "0 累计缓存写入" next to a live cache
  // READ counter is misleading (the metric simply doesn't exist for
  // the chosen protocol). The cache-READ row is unconditional, since
  // both protocol families report it.
  const cacheProtocol = getCacheProtocol(sessionProvider);
  const modelRatio = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates[agent.activeSessionId]?.ratio ?? null;
  });
  const reasoningEffort = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates[agent.activeSessionId]?.reasoningEffort ?? null;
  });
  const parentTemperature = useChatStore((s) => {
    if (!selectedAgentId) return null;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return null;
    return agent.sessionStates[agent.activeSessionId]?.temperature ?? null;
  });
  const temperature = activeCapsule
    ? (childStatus?.temperature ?? null)
    : parentTemperature;
  const openSessionCount = useChatStore((s) => {
    if (!selectedAgentId) return 0;
    const agent = s.agentStates[selectedAgentId];
    return agent?.openSessionIds?.length ?? 0;
  });
  // Historical session total for the agent — from the backend session list
  // scan (`total_count` in GET /api/agents/{id}/sessions), refreshed by
  // `agentStore.fetchSessions`. Distinct from `openSessionCount` (active tabs).
  const totalSessionCount = useAgentStore((s) => {
    if (!selectedAgentId) return 0;
    return s.agents[selectedAgentId]?.pagination.totalCount ?? 0;
  });
  const isCompacting = useChatStore((s) => {
    if (!selectedAgentId) return false;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return false;
    return agent.sessionStates[agent.activeSessionId]?.isCompacting ?? false;
  });
  const messages = useChatStore((s) => {
    if (!selectedAgentId) return EMPTY_MESSAGES;
    const agent = s.agentStates[selectedAgentId];
    if (!agent?.activeSessionId) return EMPTY_MESSAGES;
    return agent.sessionStates[agent.activeSessionId]?.messages ?? EMPTY_MESSAGES;
  });

  const { t } = useTranslation();

  // The capsule track's options: a tab appears only when it has something to
  // show (workspace needs a live agent, tasks needs a bot) AND the host keeps
  // it in `allowedTabs`. Order here is the pill order.
  const stripItems = ([
    { tab: "workspace" as const, show: !!selectedAgent?.alive },
    { tab: "setup" as const, show: true },
    { tab: "status" as const, show: true },
    { tab: "memory" as const, show: true },
    { tab: "tasks" as const, show: !!selectedAgentId },
  ] as { tab: PanelTab; show: boolean }[])
    .filter((x) => x.show && allowedTabs.includes(x.tab))
    .map(({ tab: stripTab }) => ({ key: stripTab, label: t(`rightPanel.${stripTab}`) }));

  // ── Monaco-style top-edge shadow ───────────────────────────────
  // Drives the gradient overlay under the title hairline. Unlike the chat
  // (single scroll container), each right-panel tab owns its own primary
  // scroll root (marked `data-tab-scroll`), some nested inside child
  // components, and they mount lazily per tab. We attach a native scroll
  // listener DIRECTLY to each marked root — a direct listener always fires
  // when that element scrolls (no reliance on capture propagation), and
  // because it is bound to the marked roots only, nested popups/dropdowns
  // can't flip the shadow. A MutationObserver keeps listeners attached
  // across tab switches and lazy-mounted tab content. Reset on tab switch
  // — the freshly shown tab starts at its top, and a stale `true` from the
  // previous tab would otherwise flash until the first scroll event.
  const [rightPanelScrolled, setRightPanelScrolled] = useState(false);
  const rpScrollAreaRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const root = rpScrollAreaRef.current;
    if (!root) return;

    const attached = new WeakSet<Element>();
    const onMarkedScroll = (e: Event) => {
      const t = e.target as HTMLElement;
      setRightPanelScrolled(t.scrollTop > RIGHT_PANEL_TOP_SHADOW_THRESHOLD_PX);
    };
    const sync = () => {
      root.querySelectorAll<HTMLElement>("[data-tab-scroll]").forEach((el) => {
        if (!attached.has(el)) {
          el.addEventListener("scroll", onMarkedScroll);
          attached.add(el);
        }
      });
    };
    sync();
    const mo = new MutationObserver(sync);
    mo.observe(root, { childList: true, subtree: true });
    return () => {
      mo.disconnect();
      root.querySelectorAll("[data-tab-scroll]").forEach((el) => {
        if (attached.has(el)) {
          el.removeEventListener("scroll", onMarkedScroll);
          attached.delete(el);
        }
      });
    };
  }, []);
  useEffect(() => {
    setRightPanelScrolled(false);
  }, [tab]);


  // Selected agent info (already derived above)

  // Iterations: 1-based per-session lifetime LLM-call count, sourced from
  // the Runtime-pushed `context_usage` event's `iteration` field (see
  // `ContextUsageInfo.iteration`), which is persisted in the session's
  // meta.json and therefore survives `Continue` after `max_iterations` and
  // Runtime restarts. Falls back to assistant-message count only when
  // running against a pre-iteration Runtime or before the first event
  // arrives.
  const iterations =
    contextUsage?.iteration ??
    (activeCapsule
      ? undefined
      : messages.filter((m) => m.type === "assistant").length);
  // ADR-034 Phase 5: Agent status query (fire-and-forget, no UI rendering yet).
  // Guarded on running+ready — the status endpoint proxies through the
  // Runtime and 503s against an unregistered one.  When the user starts the
  // agent, this selector re-fires the effect.
  useEffect(() => {
    if (!selectedAgentId) return;
    if (selectedAgent?.lifecycle !== "sessions_ready") return; // ADR-085: capability gate
    fetch(`${getGatewayUrl()}/api/agents/${selectedAgentId}/status`)
      .then((r) => r.ok ? r.json() : null)
      .then((data) => {
        if (data) log.debug("[RightPanel] Agent status:", data);
      })
      .catch(() => {/* ignore */});
  }, [selectedAgentId, selectedAgent?.alive, selectedAgent?.lifecycle]);

  // Per-model token statistics (agent-scoped donut in the Agent Status
  // card). "HTTP 拉完整数据, MQTT 推变化数据": the numbers come from a
  // direct gateway read of the runtime's `token_stats` aggregate; the
  // `contextUsage.agent_total_*` push values are ONLY an invalidation
  // signal — their changes debounce (≥1s) a re-fetch, never a projection.
  // No client-side cache of the stats: every agent switch / Status-tab
  // visit / invalidation re-reads the server.
  const [tokenStats, setTokenStats] = useState<TokenStatsResponse | null>(null);
  const agentTotals = tokenStats ? computeAgentTotals(tokenStats.items) : null;
  // Invalidate off parent MQTT pushes (and child HTTP when capsule active —
  // child context_usage also carries shared bot-wide agent_total_*).
  const agentTotalSource = contextUsage ?? parentContextUsage;
  const agentTotalSignal = agentTotalSource
    ? `${agentTotalSource.agent_total_input_tokens ?? ""}|${agentTotalSource.agent_total_output_tokens ?? ""}|${agentTotalSource.agent_total_cache_read_tokens ?? ""}|${agentTotalSource.agent_total_cache_write_tokens ?? ""}`
    : "";
  const refetchTokenStats = useCallback((agentId: string) => {
    void fetchAgentTokenStats(agentId).then((r) => {
      // Agent switched while in flight — drop the stale response.
      if (useAgentStore.getState().selectedAgentId === agentId) setTokenStats(r);
    });
  }, []);
  useEffect(() => {
    if (!selectedAgentId || !selectedAgent?.alive || tab !== "status") {
      setTokenStats(null);
      return;
    }
    const timer = setTimeout(() => refetchTokenStats(selectedAgentId), agentTotalSignal ? 1000 : 0);
    return () => clearTimeout(timer);
  }, [selectedAgentId, selectedAgent?.alive, tab, agentTotalSignal, refetchTokenStats]);

  return (
    <div
      className={cn(
        "relative flex flex-col shrink-0",
        embedded
          ? "min-h-0 w-full flex-1"
          : overlay
            ? "h-full w-full"
            : paneGutterClass,
      )}
      style={overlay || embedded ? undefined : { width }}
    >
      {/* Resize handle overlay — sits at the left edge. Only for a pinned
          pane: the drawer's width is the layout's width, not this panel's,
          so dragging its edge would resize nothing while looking like it
          should. */}
      {!overlay && !embedded && (
        <div
          className={paneResizeHandleClass}
          onMouseDown={onResizeStart}
        >
          <div className={paneResizeHitClass} />
        </div>
      )}
      {/* Clip container — owns the rounded-xl surface + overflow-hidden so the
          full-bleed tab content (each tab root paints bg-right-panel) gets
          clipped to the rounded box: the bottom-left corner stays symmetric
          with the top-left. The resize handle sits ABOVE it (absolute at
          -left-1), so it must stay outside this clipping box or it would be
          cut off and resizing would break. */}
      <div className={cn(!embedded && CAPSULE_PANE_CN, "flex min-h-0 flex-1 flex-col", !embedded && "bg-right-panel")}>
      {/* clean-style 1B: top segment control replaces the far-right icon
          rail. Same PanelTab values / onTabChange — only chrome moves.
          The control itself is the shared `CapsuleSegmented`, so this strip
          cannot drift from the other capsule switches in the app. */}
      {!embedded && allowedTabs.length > 1 && (
      <div className="flex min-h-[42px] shrink-0 items-center gap-1 overflow-x-auto px-2 scrollbar-none">
        <CapsuleSegmented
          items={stripItems}
          value={tab}
          onChange={onTabChange}
          ariaLabel={t("rightPanel.stripLabel")}
          semantics="tab"
          size="sm"
        />
      </div>
      )}

      {/* Tab content area — relative wrapper owns the Monaco-style top-edge
          shadow overlay (driven by rightPanelScrolled) and the capture-phase
          scroll listener that feeds it. Each tab keeps its own flex-1 scroll
          root sizing unchanged. */}
      <div ref={rpScrollAreaRef} className="relative flex min-h-0 flex-1 flex-col">
        {rightPanelScrolled && (
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-x-0 top-0 z-10 h-2 bg-linear-to-b from-black/3 to-transparent dark:from-black/40"
          />
        )}

      {/* ── Status tab content ───────────────────────────────────── */}
      {tab === "status" && (
        <OverlayScrollbar dataTabScroll className="flex-1 bg-right-panel p-3">
          {/* Chat usage — SettingsSection soft body (same as Setup).
              Always rendered: the Status page owns three statuses (chat /
              session / agent) and the chat one is a fact about this bot,
              not about which surface is in front. Rows render "—" until
              the ledger answers. Scope is THIS agent
              (`fetchChatUsage([selectedAgentId], …)`), unlike the
              composer's `ChatUsageIcon`. */}
          <SettingsSection title={t("chatUsage.titleAgent")} collapsible defaultOpen>
            <SettingsBlock className="text-xs">
              <StatRow
                label={t("chatUsage.llmCalls")}
                value={chatUsage ? String(chatUsage.llmCallCount) : undefined}
              />
              <StatRow
                label={t("chatUsage.totalInput")}
                value={chatUsage?.totalInput.toLocaleString()}
              />
              <StatRow
                label={t("chatUsage.totalOutput")}
                value={chatUsage?.totalOutput.toLocaleString()}
              />
              {(chatUsage?.totalCacheRead ?? 0) > 0 && (
                <StatRow
                  label={t("chatUsage.cacheRead")}
                  value={chatUsage?.totalCacheRead.toLocaleString()}
                />
              )}
              {(chatUsage?.totalCacheWrite ?? 0) > 0 && (
                <StatRow
                  label={t("chatUsage.cacheWrite")}
                  value={chatUsage?.totalCacheWrite.toLocaleString()}
                />
              )}
              <StatRow
                label={t("chatUsage.estCost")}
                value={formatTokenStatCost(chatUsage?.totalCost)}
              />
              {chatUsage && chatUsage.modelItems.length > 0 && (
                <>
                  <div className="mb-2 mt-1 border-t border-black/[0.04] dark:border-white/[0.06]" />
                  <ModelTokenDonut items={chatUsage.modelItems} consistent />
                </>
              )}
            </SettingsBlock>
          </SettingsSection>
          {setupTarget && typeInstances.length > 0 && (
            <SettingsSection
              title={`${setupTarget} sessions`}
              collapsible
              defaultOpen
            >
              <SettingsBlock className="text-xs space-y-3">
                {typeInstances.map((c) => {
                  const label = subagentDisplayLabel(
                    c.name,
                    c.childSessionId,
                    typeInstances,
                  );
                  const st = typeStatuses[c.childSessionId];
                  return (
                    <div
                      key={c.childSessionId}
                      className="rounded border border-black/[0.04] px-2 py-2 dark:border-white/[0.06]"
                      data-testid="subagent-type-instance-status"
                      data-label={label}
                    >
                      <div className="mb-2 flex items-center justify-between gap-2">
                        <span className="truncate font-medium text-text-secondary">
                          {label}
                        </span>
                        <span className="truncate font-mono text-10 text-fg-quiet">
                          {c.childSessionId}
                        </span>
                      </div>
                      <SessionStatusMetrics
                        t={t}
                        contextUsage={st?.context_usage ?? null}
                        provider={st?.provider ?? null}
                        model={st?.model ?? null}
                        temperature={st?.temperature ?? null}
                        sessionStatus={st?.session_status ?? null}
                        fallbackStatusLabel={c.liveStatus ?? undefined}
                        showNoContextFallback
                      />
                    </div>
                  );
                })}
              </SettingsBlock>
            </SettingsSection>
          )}

          <SettingsSection title={t("rightPanel.sessionStatus")} collapsible defaultOpen>
            <SettingsBlock className="text-xs">
              <SessionStatusMetrics
                t={t}
                contextUsage={contextUsage}
                provider={sessionProvider}
                model={sessionModel}
                temperature={temperature}
                sessionStatus={sessionStatus}
                tokenUsage={tokenUsage}
                modelRatio={modelRatio}
                reasoningEffort={reasoningEffort}
                providerAlias={sessionProviderAlias}
                iterations={iterations}
                isCompacting={isCompacting}
                showNoContextFallback
              />
            </SettingsBlock>
          </SettingsSection>

          <SettingsSection title={t("rightPanel.agentStatus")} collapsible defaultOpen>
            <SettingsBlock className="text-xs">
              {selectedAgent ? (
                <>
                  <div className="flex justify-between py-1">
                    <span className="text-text-tertiary">{t("rightPanel.sessionStatusLabel")}</span>
                    <span className="flex items-center gap-1.5">
                      <span
                        className={cn(
                          "inline-block h-2 w-2 rounded-full",
                          selectedAgent.alive ? "bg-[var(--color-accent)]" : "bg-surface-strong",
                        )}
                      />
                      <span className="text-text-secondary ">
                        {selectedAgent.alive ? t("rightPanel.running") : t("rightPanel.stopped")}
                      </span>
                    </span>
                  </div>
                  <div className="flex justify-between py-1">
                    <span className="text-text-tertiary">{t("rightPanel.agent")}</span>
                    <span className="text-text-secondary ">{selectedAgent.name}</span>
                  </div>
                  <div className="flex justify-between py-1">
                    <span className="text-text-tertiary">{t("rightPanel.version")}</span>
                    <span className="text-text-secondary ">{selectedAgent.version}</span>
                  </div>
                  <div className="flex justify-between py-1">
                    <span className="text-text-tertiary">{t("rightPanel.activeSessions")}</span>
                    <span className="text-text-secondary ">{openSessionCount}</span>
                  </div>
                  <div className="flex justify-between py-1">
                    <span className="text-text-tertiary">{t("rightPanel.totalSessions")}</span>
                    <span className="text-text-secondary ">{totalSessionCount}</span>
                  </div>
                  <div className="my-2 border-t border-black/[0.04] dark:border-white/[0.06]" />
                  {tokenStats && tokenStats.items.length > 0 && (
                    <ModelTokenDonut items={tokenStats.items} consistent={tokenStats.consistent} />
                  )}
                  <div className="flex justify-between py-1">
                    <span className="text-text-tertiary">{t("rightPanel.agentTotalInputTokens")}</span>
                    <span className="font-mono text-text-secondary ">
                      {agentTotals ? agentTotals.totalInput.toLocaleString() : "—"}
                    </span>
                  </div>
                  <div className="flex justify-between py-1">
                    <span className="text-text-tertiary">{t("rightPanel.agentTotalOutputTokens")}</span>
                    <span className="font-mono text-text-secondary ">
                      {agentTotals ? agentTotals.totalOutput.toLocaleString() : "—"}
                    </span>
                  </div>
                  <div className="flex justify-between py-1">
                    <span className="text-text-tertiary">{t("rightPanel.agentTotalCacheReadTokens")}</span>
                    <span className="font-mono text-text-secondary ">
                      {agentTotals ? agentTotals.totalCacheRead.toLocaleString() : "—"}
                    </span>
                  </div>
                  {cacheProtocol === "anthropic" && (
                    <div className="flex justify-between py-1">
                      <span className="text-text-tertiary">{t("rightPanel.agentTotalCacheWriteTokens")}</span>
                      <span className="font-mono text-text-secondary ">
                        {agentTotals ? agentTotals.totalCacheWrite.toLocaleString() : "—"}
                      </span>
                    </div>
                  )}
                </>
              ) : (
                <div className="py-1 text-text-tertiary ">{t("rightPanel.noAgentSelected")}</div>
              )}
            </SettingsBlock>
          </SettingsSection>
        </OverlayScrollbar>
      )}

      {/* ── Memory tab content — CSS visibility preserves component state across tab switches ── */}
      {allowedTabs.includes("memory") && (
      <div
        className="flex min-h-0 flex-1 flex-col overflow-hidden"
        style={{ display: tab === "memory" ? "flex" : "none" }}
      >
        <MemoryPanel />
      </div>
      )}

      {/* ── Setup tab content ─────────────────────────────────────── */}
      {/* CSS visibility (not conditional mount): remounting AgentSetupTab
          re-ran PermissionDialog's guests/directory fetch and the
          Permissions card height jumped every time the user left Setup
          (e.g. Status) and came back. Same keep-alive as Memory/Workspace.
          The Setup panel is a page per section now — the tab picks the
          section, the component keeps them all mounted. */}
      {allowedTabs.includes("setup") && (
      <div
        className="flex min-h-0 flex-1 flex-col overflow-hidden"
        style={{ display: isSetupSection(tab) ? "flex" : "none" }}
      >
        <AgentSetupTab section={isSetupSection(tab) ? tab : "setup"} />
      </div>
      )}

      {/* ── Tasks tab content ─────────────────────────────────────── */}
      {/* 同一个 bot 的任务面板：界面与项目群聊右侧的那份同一组件
          (`TasksColumnFlow`)，数据换成"指派给这个 bot 的任务"。 */}
      {tab === "tasks" && selectedAgentId && (
        <AgentTasksPanel agentId={selectedAgentId} />
      )}

      {/* ── Workspace tab content ─────────────────────────────────── */}
      {allowedTabs.includes("workspace") && (
      <div
        className="flex min-h-0 flex-1 flex-col overflow-hidden"
        style={{ display: tab === "workspace" ? "flex" : "none" }}
      >
        <WorkspaceExplorer />
      </div>
      )}
      </div>
      </div> {/* end: tab content area wrapper */}
    </div>

  );
}

/**
 * Shared Session Status body — primary exec session and ADR-135 child
 * instance cards render the same fields when the Runtime has them.
 * Optional rows stay hidden / "—" when the snapshot lacks that metric.
 */
function SessionStatusMetrics({
  t,
  contextUsage,
  provider,
  model,
  temperature,
  sessionStatus,
  tokenUsage,
  modelRatio,
  reasoningEffort,
  providerAlias,
  iterations,
  isCompacting,
  fallbackStatusLabel,
  showNoContextFallback,
}: {
  t: (key: string) => string;
  contextUsage: ContextUsageInfo | null | undefined;
  provider?: string | null;
  model?: string | null;
  temperature?: number | null;
  sessionStatus?: SessionStatus | null;
  tokenUsage?: TokenUsage | null;
  modelRatio?: number | null;
  reasoningEffort?: string | null;
  providerAlias?: string | null;
  iterations?: number | string | null;
  isCompacting?: boolean;
  /** When live `session_status` is missing (poll miss), show capsule liveStatus. */
  fallbackStatusLabel?: string;
  showNoContextFallback?: boolean;
}) {
  // ADR-066 §6: session-lifetime cache hit ratio (same policy as the primary
  // Session Status surface). Denominator is front-end UX policy.
  const cacheStats = computeCacheHitStats(provider ?? null, contextUsage, "cumulative");
  const cacheHitRateLabel = formatCacheHitRate(cacheStats.ratio);
  const cacheHitRatePercent =
    cacheStats.ratio != null ? Math.round(cacheStats.ratio * 100) : 0;
  const phase = getProcessingPhase(sessionStatus ?? null);
  const statusText = sessionStatus
    ? sessionStatus.status.replace(/_/g, " ")
    : fallbackStatusLabel ?? "\u2014";
  const iterationValue =
    iterations != null && iterations !== ""
      ? String(iterations)
      : contextUsage?.iteration != null
        ? String(contextUsage.iteration)
        : undefined;

  return (
    <>
      {contextUsage ? (
        <div className="mb-3">
          <div className="mb-1 flex items-center justify-between">
            <span className="text-text-tertiary">{t("rightPanel.contextUsage")}</span>
            <span className="font-mono font-medium" style={{ color: "var(--color-accent)" }}>
              {formatPercent(contextUsage.usage_percent)}%
            </span>
          </div>
          <div className="mb-1.5 h-1.5 overflow-hidden rounded-full bg-surface-hover">
            <div
              className="h-full rounded-full transition-all duration-300"
              style={{
                backgroundColor: "var(--color-accent)",
                width: `${contextUsage.usage_percent}%`,
              }}
            />
          </div>
          <div className="flex justify-between text-text-tertiary">
            <span>
              {formatTokenCount(contextUsage.total_tokens)} {t("rightPanel.used")}
            </span>
            <span>
              {formatTokenCount(contextUsage.usable_context)} /{" "}
              {formatTokenCount(contextUsage.context_window)} {t("rightPanel.available")}
            </span>
          </div>
          {isCompacting && (
            <div className="mt-1 flex items-center gap-1.5">
              <span className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-[var(--color-accent)]" />
              <span className="thinking-shimmer text-text-tertiary">
                {t("rightPanel.compacting")}
              </span>
            </div>
          )}
        </div>
      ) : showNoContextFallback ? (
        <div className="mb-3 italic text-text-tertiary">{t("rightPanel.noContextData")}</div>
      ) : null}

      {hasCacheData(contextUsage, "cumulative") && (
        <div className="mb-3">
          <div className="mb-1 flex items-center justify-between">
            <span className="text-text-tertiary">{t("rightPanel.cacheHitRatio")}</span>
            <span className="font-mono font-medium" style={{ color: "var(--color-accent)" }}>
              {cacheHitRateLabel ?? "\u2014"}
            </span>
          </div>
          {cacheHitRateLabel !== null && (
            <div className="mb-1.5 h-1.5 overflow-hidden rounded-full bg-surface-hover">
              <div
                className="h-full rounded-full transition-all duration-300"
                style={{
                  backgroundColor: "var(--color-accent)",
                  width: `${cacheHitRatePercent}%`,
                }}
              />
            </div>
          )}
          <div className="flex justify-between text-text-tertiary">
            <span>
              {formatTokenCount(cacheStats.numerator)} {t("rightPanel.cached")}
            </span>
            <span>
              {formatTokenCount(cacheStats.denominator)} {t("rightPanel.promptTokens")}
            </span>
          </div>
        </div>
      )}

      {contextUsage && (
        <div className="mb-2 border-t border-black/[0.04] dark:border-white/[0.06]" />
      )}
      <StatRow
        label={t("rightPanel.promptTokens")}
        value={(tokenUsage?.prompt_tokens ?? contextUsage?.input_tokens)?.toLocaleString()}
      />
      <StatRow
        label={t("rightPanel.completionTokens")}
        value={(
          tokenUsage?.completion_tokens ?? contextUsage?.output_tokens
        )?.toLocaleString()}
      />
      <StatRow
        label={t("rightPanel.totalInputTokens")}
        value={contextUsage?.total_input_tokens?.toLocaleString()}
      />
      <StatRow
        label={t("rightPanel.totalOutputTokens")}
        value={contextUsage?.total_output_tokens?.toLocaleString()}
      />
      <StatRow
        label={t("rightPanel.labelCharactersPerToken")}
        value={modelRatio != null ? modelRatio.toFixed(2) : undefined}
      />
      <StatRow
        label={t("rightPanel.labelAvgOutputSpeed")}
        value={contextUsage?.avg_tps != null ? contextUsage.avg_tps.toFixed(1) : undefined}
      />
      <StatRow
        label={t("rightPanel.labelAvgFirstTokenLatency")}
        value={
          contextUsage?.avg_ttft_ms != null
            ? Math.round(contextUsage.avg_ttft_ms).toString()
            : undefined
        }
      />
      <div className="my-2 border-t border-black/[0.04] dark:border-white/[0.06]" />
      <StatRow label={t("rightPanel.iterations")} value={iterationValue} />
      {model ? <StatRow label={t("rightPanel.labelModel")} value={model} /> : null}
      {provider ? <StatRow label={t("rightPanel.labelProvider")} value={provider} /> : null}
      {providerAlias ? (
        <StatRow label={t("rightPanel.labelApiKeyAlias")} value={providerAlias} />
      ) : null}
      {reasoningEffort != null ? (
        <StatRow
          label={t("rightPanel.labelThinkingLevel")}
          value={reasoningEffort.charAt(0).toUpperCase() + reasoningEffort.slice(1)}
        />
      ) : null}
      <StatRow
        label={t("rightPanel.labelTemperature")}
        value={temperature != null ? temperature.toFixed(2) : undefined}
      />
      <div className="flex justify-between py-1">
        <span className="text-text-tertiary">{t("rightPanel.sessionStatusLabel")}</span>
        <span className="flex items-center gap-1.5 text-text-secondary">
          <span
            className={cn(
              "inline-block h-2 w-2 rounded-full",
              phase === "thinking" && "bg-purple-500",
              phase === "streaming" && "bg-[var(--color-accent)]",
              phase === "waiting" && "bg-loading",
              phase === "tool_executing" && "bg-info-solid",
              phase === "waiting_approval" && "bg-warning-solid",
              phase === "paused" && "bg-warning-solid",
              (phase === "idle" || !sessionStatus) && "bg-surface-strong",
            )}
          />
          {statusText}
        </span>
      </div>
    </>
  );
}

function formatTokenCount(n: number): string {
  // M uses 2 decimals (= 10K granularity) so e.g. 2.71M and 2.78M
  // don't both collapse to "2.7M"; that was previously impossible
  // to distinguish in the cache-vs-input pair of the Session Status
  // panel because the gap between them was under 100K.
  // K keeps 1 decimal (100-token granularity) — at K scale that
  // resolution is still finer than any visual difference the eye
  // can pick out next to a M-scale neighbour, and bumping it would
  // just widen the column without adding real signal.
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return n.toString();
}

function StatRow({ label, value }: { label: string; value?: string }) {
  return (
    <div className="flex items-center justify-between gap-2 py-1">
      <span className="shrink-0 text-text-tertiary">{label}</span>
      <span
        className="min-w-0 truncate font-mono text-text-secondary "
        title={value}
      >
        {value ?? "\u2014"}
      </span>
    </div>
  );
}

/**
 * Resolve the apikey alias to show in the right-panel Session Status
 * card for the active session. Returns `null` when:
 *   - the session has no provider or no account pick yet
 *   - the provider has fewer than two accounts (single-account
 *     providers don't need the row)
 *   - the picked account_id isn't in the vault (e.g. it was deleted
 *     after the session started; UI degrades silently rather than
 *     surfacing a stale alias)
 *
 * Mirrors the gating the input-box model menu uses
 * (`accounts.length > 1`): an alias is only worth showing when the
 * operator has a choice to make. Exported (not just `function`) so the
 * unit test can exercise every branch without spinning up the full
 * panel.
 */
export function resolveSessionProviderAlias(
  provider: string | null,
  providerAccountId: string | null,
  providerAccounts: Record<string, ProviderAccount[]>,
): string | null {
  if (!provider || !providerAccountId) return null;
  const accounts = providerAccounts[provider] ?? [];
  if (accounts.length <= 1) return null;
  return accounts.find((a) => a.accountId === providerAccountId)?.alias ?? null;
}
