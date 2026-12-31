/**
 * ChatUsageIcon — per-chat context-usage control on Chat composers.
 *
 * ADR-135 §9: the chat agent is an ordinary session with a real context
 * window (D22 / D24). This control therefore speaks the same grammar as the
 * execution surface's `ContextUsageIcon`:
 *
 *   - **1:1 (one agent)** → `ContextUsageIcon` with `role="chat"` (fold+slide
 *     compress, no window pencil; D24 forbids LLM summary).
 *   - **Group (many agents)** → one summary row per bot, columns in reading
 *     order: avatar · name · ring · percent · used / window · trim. No
 *     five-category breakdown.
 *
 * Data is live `context_usage` on the chat-host conversation session, keyed
 * via `useChatHostSession` (user Chat log id → host UUID, subagent resolve
 * with the ADR-100 bound-primary fallback).
 */
import { useEffect, useRef, useState } from "react";
import { Gauge, Minimize2, Route, X } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { getGatewayUrl } from "../../lib/config";
import { useAuthStore } from "../../stores/authStore";
import { useChatStore } from "../../stores/chatStore";
import {
  useChatHostSession,
  useChatHostSessionMap,
} from "../../hooks/useChatHostSessionId";
import { formatDetailedPercent } from "../../lib/contextUsageBreakdown";
import { COMPRESS_SUMMARY } from "../../lib/session-control";
import { useSessionReadOnly } from "../../lib/session-write-access";
import { getProcessingPhase } from "../../lib/types";
import { toolbarIconButton } from "../../lib/ui-styles";
import { cn } from "../../lib/utils";
import { AgentAvatar } from "../common/AgentAvatar";
import { CircularProgressIcon } from "./CircularProgressIcon";
import { ContextUsageIcon } from "./ContextUsageIcon";

/** What a roster id resolves to for one usage row (name + avatar, same
 *  resolution the transcript bubbles use — never a bare id fragment). */
export interface ChatUsageParticipant {
  name: string;
  avatarUrl?: string | null;
  builtinAvatarId?: string | null;
}

function formatTokens(n: number | undefined): string {
  if (n == null) return "—";
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(n);
}

export function ChatUsageIcon({
  agentIds,
  chatSessionId,
  resolveWho,
  citedHostByAgent = {},
  pollWhileMissing = false,
}: {
  agentIds: string[];
  chatSessionId: string;
  resolveWho?: (id: string) => ChatUsageParticipant;
  /** Kept for call-site compatibility; Status link lives inside ContextUsageIcon. */
  editableAgentId?: string;
  /** Optional host UUIDs already known from answer citations, keyed by agent. */
  citedHostByAgent?: Record<string, string>;
  /** Match the wait-line hook: poll while a turn is live and the host is not minted yet. */
  pollWhileMissing?: boolean;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const closeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const singleAgent = agentIds.length === 1 ? agentIds[0] : null;
  // 1:1 uses the merged resolver: the host is either the subagent's or an
  // ADR-100 bound primary execution session, which `chat/resolve` 404s on —
  // reading the subagent map alone left the whole control unrendered there.
  const { hostSessionId: singleHost } = useChatHostSession(
    singleAgent ?? undefined,
    chatSessionId,
    singleAgent ? [citedHostByAgent[singleAgent] ?? ""] : [],
    pollWhileMissing,
  );
  // Group: one subagent host per bot. Empty roster for 1:1 — the merged hook
  // above already owns that path.
  const hostByAgent = useChatHostSessionMap(
    singleAgent ? [] : agentIds,
    chatSessionId,
    citedHostByAgent,
    { pollWhileMissing },
  );

  // Max occupancy across resolved hosts — a primitive so the selector's
  // identity stays stable (an array snapshot would re-render forever).
  const ringPercent = useChatStore((s) => {
    let max = 0;
    for (const id of agentIds) {
      const host = hostByAgent[id];
      if (!host) continue;
      const pct =
        s.agentStates[id]?.sessionStates[host]?.contextUsage?.usage_percent ?? 0;
      if (pct > max) max = pct;
    }
    return max;
  });

  useEffect(() => {
    return () => {
      if (closeTimerRef.current) clearTimeout(closeTimerRef.current);
    };
  }, []);

  if (agentIds.length === 0 || !chatSessionId) return null;

  // ── 1:1: reuse the execute menu (chat variant) ──────────────────────
  if (singleAgent && singleHost) {
    return (
      <ContextUsageIcon
        agentId={singleAgent}
        sessionId={singleHost}
        role="chat"
        // Same popover-open refresh execute composers use when a surface
        // does not keep a dedicated live subscription hot.
        refreshOnOpen
      />
    );
  }
  if (singleAgent && !singleHost) return null;

  // ── Group: one summary row per bot ──────────────────────────────────
  if (Object.keys(hostByAgent).length === 0) return null;

  const handleMouseEnter = () => {
    if (closeTimerRef.current) clearTimeout(closeTimerRef.current);
    setOpen(true);
  };
  const handleMouseLeave = () => {
    closeTimerRef.current = setTimeout(() => setOpen(false), 150);
  };

  return (
    <div
      className="relative"
      onMouseEnter={handleMouseEnter}
      onMouseLeave={handleMouseLeave}
    >
      <button
        type="button"
        className={toolbarIconButton}
        aria-label={t("chatUsage.ariaLabel")}
        aria-expanded={open}
      >
        {ringPercent > 0 ? (
          <CircularProgressIcon usagePercent={ringPercent} />
        ) : (
          <Gauge size={16} strokeWidth={2} />
        )}
      </button>

      {open && (
        <div
          role="dialog"
          aria-label={t("chatUsage.title")}
          className="absolute bottom-full right-0 z-50 mb-2 w-[23rem] max-h-[calc(100vh-32px)] select-none overflow-y-auto overscroll-contain rounded-md border border-border-outer bg-modal-surface text-text-secondary shadow-lg"
        >
          <div className="flex items-center justify-between px-3 pt-2.5">
            <h2 className="text-sm font-normal text-text-secondary">
              {t("chatUsage.title")}
            </h2>
            <button
              type="button"
              onClick={() => setOpen(false)}
              aria-label={t("chatUsage.close")}
              title={t("chatUsage.close")}
              className="rounded p-1 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary dark:hover:bg-[var(--color-accent)]/15"
            >
              <X size={14} strokeWidth={2.25} />
            </button>
          </div>

          <div className="px-3 pb-3 pt-2.5 text-xs">
            <GroupBotUsageList
              agentIds={agentIds}
              hostByAgent={hostByAgent}
              resolveWho={resolveWho}
            />
            <RouteUsageRow chatSessionId={chatSessionId} />
          </div>
        </div>
      )}
    </div>
  );
}

/** Mirrors acowork-user `RouteUsage` (ADR-137 D12). */
interface RouteUsage {
  calls: number;
  prompt_tokens: number;
  completion_tokens: number;
}

/**
 * ADR-137 D12: the group's routing spend, one line under the bot rows. A
 * routing judgement is a bare one-shot call — no conversation, so there is no
 * window to compare against and no per-turn figure worth showing. Only the
 * running total is read (on every open, since the popover is short-lived and
 * the figure changes outside any store subscription); a group with no billable
 * judgement renders nothing rather than a zero.
 */
function RouteUsageRow({ chatSessionId }: { chatSessionId: string }) {
  const { t } = useTranslation();
  const [usage, setUsage] = useState<RouteUsage | null>(null);
  useEffect(() => {
    if (typeof fetch !== "function") return;
    let alive = true;
    setUsage(null);
    // Same bearer header as every other chat-session read: the user service
    // identifies the caller from it, and an anonymous GET is a 401 — which
    // would keep this row from ever rendering.
    const token = useAuthStore.getState().accessToken;
    fetch(
      `${getGatewayUrl()}/api/chat-sessions/${encodeURIComponent(chatSessionId)}/route`,
      { headers: token ? { Authorization: `Bearer ${token}` } : {} },
    )
      .then((resp) => (resp.ok ? resp.json() : null))
      .then((body: { route_usage?: RouteUsage } | null) => {
        if (alive) setUsage(body?.route_usage ?? null);
      })
      .catch(() => {
        if (alive) setUsage(null);
      });
    return () => {
      alive = false;
    };
  }, [chatSessionId]);
  if (!usage || usage.calls === 0) return null;
  return (
    <div
      data-testid="route-usage"
      className="flex items-center justify-between gap-2 border-t border-border-outer/50 py-2 pl-7 mt-2"
      title={t("chatUsage.routeHint")}
    >
      <span className="flex min-w-0 items-center gap-1.5">
        <Route size={12} strokeWidth={2} className="shrink-0 text-text-tertiary" />
        <span className="truncate text-text-secondary">{t("chatUsage.route")}</span>
      </span>
      <span className="ml-2 shrink-0 font-mono text-text-tertiary">
        {t("chatUsage.routeTotal")}
        <span className="text-text-disabled"> </span>
        {formatTokens(usage.prompt_tokens + usage.completion_tokens)}
      </span>
    </div>
  );
}

/** Isolated so the list can subscribe to store slices without breaking hooks. */
function GroupBotUsageList({
  agentIds,
  hostByAgent,
  resolveWho,
}: {
  agentIds: string[];
  hostByAgent: Record<string, string>;
  resolveWho?: (id: string) => ChatUsageParticipant;
}) {
  const { t } = useTranslation();
  // Subscribe to a primitive fingerprint so we re-render on usage pushes
  // without returning a fresh array from the selector every time.
  const usageFingerprint = useChatStore((s) =>
    agentIds
      .map((agentId) => {
        const host = hostByAgent[agentId];
        const cu = host
          ? s.agentStates[agentId]?.sessionStates[host]?.contextUsage
          : null;
        return cu
          ? `${agentId}:${cu.usage_percent}:${cu.total_tokens}:${cu.context_window}`
          : `${agentId}:-`;
      })
      .join("|"),
  );
  const entries = agentIds.map((agentId) => {
    const host = hostByAgent[agentId];
    const cu = host
      ? useChatStore.getState().agentStates[agentId]?.sessionStates[host]
          ?.contextUsage ?? null
      : null;
    return {
      agentId,
      percent: cu?.usage_percent ?? 0,
      used: cu?.total_tokens,
      window: cu?.context_window,
      hasData: cu != null,
    };
  });
  void usageFingerprint;

  if (entries.every((e) => !e.hasData)) {
    return (
      <div className="py-2 text-center text-text-tertiary italic">
        {t("chatUsage.noData")}
      </div>
    );
  }

  return (
    <div className="space-y-1.5">
      {entries.map((e) => (
        <BotUsageRow
          key={e.agentId}
          agentId={e.agentId}
          hostSessionId={hostByAgent[e.agentId] ?? null}
          who={resolveWho?.(e.agentId)}
          percent={e.percent}
          used={e.used}
          windowTokens={e.window}
          hasData={e.hasData}
        />
      ))}
    </div>
  );
}

/**
 * One bot's row, in reading order: avatar · name · ring · percent · used /
 * window · trim. The trim button is the group's counterpart of 1:1's chat
 * compress (fold+slide, ADR-135 D24) and stays rendered but disabled when the
 * gate refuses — removing it would shuffle the fixed-width columns per row.
 * The ring sits against its percentage (they are one fact), and the
 * numeric columns are fixed-width and right-aligned so they stack into
 * columns across rows — a ragged figure column is what made this list
 * unreadable at a glance.
 */
function BotUsageRow({
  agentId,
  hostSessionId,
  who,
  percent,
  used,
  windowTokens,
  hasData,
}: {
  agentId: string;
  hostSessionId: string | null;
  who?: ChatUsageParticipant;
  percent: number;
  used?: number;
  windowTokens?: number;
  hasData: boolean;
}) {
  const { t } = useTranslation();
  const name = who?.name || agentId.slice(0, 8);
  // Gating mirrors 1:1's ContextUsageIcon (role="chat"): idle host, not already
  // compacting (chat compress is a sync fold+slide with no cancel, ADR-135 D24),
  // a usage figure to act on, and a writable session. Read as primitives in the
  // row itself so GroupBotUsageList's fingerprint selector stays a string —
  // zustand v5 compares with Object.is.
  const isCompacting = useChatStore((s) =>
    hostSessionId
      ? s.agentStates[agentId]?.sessionStates[hostSessionId]?.isCompacting ?? false
      : false,
  );
  const sessionStatus = useChatStore((s) =>
    hostSessionId
      ? s.agentStates[agentId]?.sessionStates[hostSessionId]?.sessionStatus ?? null
      : null,
  );
  const sendCompressAction = useChatStore((s) => s.sendCompressAction);
  const readOnly = useSessionReadOnly(agentId, hostSessionId);
  const canAct =
    getProcessingPhase(sessionStatus) === "idle" &&
    !isCompacting &&
    hasData &&
    !readOnly;
  const trimLabel = t("contextUsage.compressChatWindow");

  const handleTrim = () => {
    if (!canAct || !hostSessionId) return;
    // Same wire as 1:1 — the Runtime's chat branch folds+slides instead of
    // summarising. The popover stays open: a group may trim several bots.
    sendCompressAction(agentId, hostSessionId, COMPRESS_SUMMARY);
  };

  return (
    <div data-testid="bot-usage-row" className="flex items-center gap-2 py-1">
      <AgentAvatar
        agentId={agentId}
        displayName={name}
        avatarUrl={who?.avatarUrl ?? null}
        builtinAvatarId={who?.builtinAvatarId ?? null}
        size={20}
        className="shrink-0"
      />
      <span className="min-w-0 flex-1 truncate text-text-secondary" title={name}>
        {name}
      </span>
      <span className="flex shrink-0 items-center gap-1.5">
        <CircularProgressIcon usagePercent={percent} />
        <span className="w-12 text-right font-mono tabular-nums text-text-secondary">
          {hasData ? `${formatDetailedPercent(percent)}%` : "—"}
        </span>
      </span>
      <span className="w-[7rem] shrink-0 text-right font-mono tabular-nums text-text-tertiary">
        {hasData ? (
          <>
            {formatTokens(used)}
            <span className="text-text-disabled"> / </span>
            {formatTokens(windowTokens)}
          </>
        ) : null}
      </span>
      <button
        type="button"
        onClick={handleTrim}
        disabled={!canAct}
        aria-label={trimLabel}
        title={trimLabel}
        className={cn(toolbarIconButton, "disabled:opacity-40")}
      >
        <Minimize2 size={14} />
      </button>
    </div>
  );
}
