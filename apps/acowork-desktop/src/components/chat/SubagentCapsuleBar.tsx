/**
 * ADR-135 D12 U5/U6: secondary capsule strip under SessionTabBar.
 * Only capsules bound to the current parent exec session; never in openSessionIds.
 * U8: attention dot while a projected child card waits on the parent surface.
 *
 * Also hydrates from the parent transcript — including history `explore_stub`
 * facts — so finished / reopened sessions keep a durable specialist index.
 */

import { useEffect, useRef } from "react";
import { X } from "lucide-react";
import { cn } from "../../lib/utils";
import {
  useSubagentCapsuleStore,
  parseSubagentTargetFromCall,
  discoverCapsulesFromMessages,
  isCapsuleDismissed,
  isSubagentDispatchTool,
  shouldStopInFlightPoll,
  stubsNeedingSubagentDetail,
  resolveInProcessSubagentRef,
  fetchInFlightSubagents,
  capsuleKey,
  subagentDisplayLabel,
  type DismissedCapsule,
  type SubagentCapsule,
  type SubagentLiveStatus,
} from "../../stores/subagentCapsuleStore";
import { useChatStore } from "../../stores/chatStore";
import { getProcessingPhase, type ToolApprovalNeededEvent } from "../../lib/types";
import { useTranslation } from "../../i18n/useTranslation";

type Props = {
  agentId: string;
};

/** Stable empties — Zustand `?? []` / `?? {}` would re-render forever. */
const EMPTY_MESSAGES: {
  id?: string;
  type?: string;
  toolName?: string;
  toolCallId?: string;
  content?: string;
  toolStatus?: string;
  toolData?: Record<string, unknown>;
  metadata?: Record<string, unknown>;
  exploreStub?: {
    tools?: string[];
    facts?: Record<string, unknown>[];
    start?: number;
    end?: number;
  };
}[] = [];
const EMPTY_BY_PARENT: Record<string, SubagentCapsule[]> = {};
const EMPTY_CAPSULES: SubagentCapsule[] = [];
const EMPTY_NAMES: DismissedCapsule[] = [];
const EMPTY_APPROVALS: Record<string, ToolApprovalNeededEvent> = {};
const EMPTY_DISMISSED: Record<string, DismissedCapsule[]> = {};
const EMPTY_DETAILS: Record<
  string,
  { rows?: { type?: string; toolName?: string; toolCallId?: string; content?: string; toolStatus?: string; toolData?: Record<string, unknown>; metadata?: Record<string, unknown> }[]; error?: boolean }
> = {};

function approvalMatchesSession(
  approval: ToolApprovalNeededEvent,
  currentSessionId?: string | null,
): boolean {
  if (approval.session_id === undefined || approval.session_id === null) return true;
  return approval.session_id === currentSessionId;
}

/** Name of the in-flight specialist dispatch under this parent, if any. */
function inFlightSubagentName(
  messages: { type?: string; toolName?: string; toolCallId?: string; content?: string }[],
): string | null {
  const done = new Set(
    messages
      .filter((m) => m.type === "tool_result" && m.toolCallId)
      .map((m) => m.toolCallId as string),
  );
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (m.type !== "tool_call" || !isSubagentDispatchTool(m.toolName) || !m.toolCallId) {
      continue;
    }
    if (done.has(m.toolCallId)) continue;
    return parseSubagentTargetFromCall(m.content ?? "", m.toolName);
  }
  return null;
}

export function SubagentCapsuleBar({ agentId }: Props) {
  const { t } = useTranslation();
  const parentSessionId = useChatStore((s) => s.agentStates[agentId]?.activeSessionId ?? null);
  const messages = useChatStore((s) => {
    if (!parentSessionId) return EMPTY_MESSAGES;
    return (
      s.agentStates[agentId]?.sessionStates[parentSessionId]?.messages ?? EMPTY_MESSAGES
    );
  });
  const exploreDetails = useChatStore((s) => {
    if (!parentSessionId) return EMPTY_DETAILS;
    return (
      s.agentStates[agentId]?.sessionStates[parentSessionId]?.exploreDetails ?? EMPTY_DETAILS
    );
  });
  const fetchExploreDetail = useChatStore((s) => s.fetchExploreDetail);
  const sessionStatus = useChatStore((s) => {
    if (!parentSessionId) return null;
    return s.agentStates[agentId]?.sessionStates[parentSessionId]?.sessionStatus ?? null;
  });
  const pendingApproval = useChatStore((s) => {
    if (!parentSessionId) return EMPTY_APPROVALS;
    return (
      s.agentStates[agentId]?.sessionStates[parentSessionId]?.pendingApproval ??
      EMPTY_APPROVALS
    );
  });
  const byParent = useSubagentCapsuleStore(
    (s) => s.agents[agentId]?.byParent ?? EMPTY_BY_PARENT,
  );
  const dismissedByParent = useSubagentCapsuleStore(
    (s) => s.agents[agentId]?.dismissedByParent ?? EMPTY_DISMISSED,
  );
  const activeKey = useSubagentCapsuleStore((s) => s.agents[agentId]?.activeKey ?? null);
  const setActive = useSubagentCapsuleStore((s) => s.setActive);
  const openCapsule = useSubagentCapsuleStore((s) => s.openCapsule);
  const closeCapsule = useSubagentCapsuleStore((s) => s.closeCapsule);
  const clearParent = useSubagentCapsuleStore((s) => s.clearParent);

  const capsules: SubagentCapsule[] = parentSessionId
    ? (byParent[parentSessionId] ?? EMPTY_CAPSULES)
    : EMPTY_CAPSULES;
  const dismissed = parentSessionId
    ? (dismissedByParent[parentSessionId] ?? EMPTY_NAMES)
    : EMPTY_NAMES;

  // Capsules are bound to ONE parent exec session *per agent*: switching
  // session or agent drops the outgoing parent's idle pin set (and the Runtime
  // refs it held) instead of accumulating them for the life of the app
  // (ADR-135 D12/D13). Still-live capsules keep their pin — see clearParent.
  // Both halves of the pair are tracked, because clearParent needs the OUTGOING
  // agent id after the prop has already been re-rendered with the new one.
  const previousParentRef = useRef<{
    agentId: string;
    parentSessionId: string | null;
  }>({ agentId, parentSessionId });
  useEffect(() => {
    const previous = previousParentRef.current;
    previousParentRef.current = { agentId, parentSessionId };
    if (
      previous.parentSessionId &&
      (previous.agentId !== agentId ||
        previous.parentSessionId !== parentSessionId)
    ) {
      clearParent(previous.agentId, previous.parentSessionId);
    }
  }, [agentId, parentSessionId, clearParent]);

  // History stubs that mention intent_send but predate FACT_KEYS forwarding:
  // pull detail rows once so we can recover subagent session ids. Deferred off
  // the session-open critical path — a long history has one such stub per
  // specialist turn, and each is a sequential slice walk on the Gateway.
  useEffect(() => {
    if (!parentSessionId) return;
    const pending = stubsNeedingSubagentDetail(messages).filter(
      (need) => !exploreDetails[need.id]?.rows && !exploreDetails[need.id]?.error,
    );
    if (pending.length === 0) return;
    const run = () => {
      for (const need of pending) {
        void fetchExploreDetail(agentId, parentSessionId, need.id, need.stub);
      }
    };
    // requestIdleCallback where available (WebView2 / WKWebView), a macrotask
    // where it is not — either way the pass leaves the open critical path.
    const idleWin = window as unknown as {
      requestIdleCallback?: (cb: () => void, opts?: { timeout?: number }) => number;
      cancelIdleCallback?: (handle: number) => void;
    };
    if (typeof idleWin.requestIdleCallback === "function") {
      const handle = idleWin.requestIdleCallback(run, { timeout: 2000 });
      return () => idleWin.cancelIdleCallback?.(handle);
    }
    const timer = window.setTimeout(run, 0);
    return () => window.clearTimeout(timer);
  }, [agentId, parentSessionId, messages, exploreDetails, fetchExploreDetail]);

  // Hydrate the bar from the parent transcript (live pairs + stub facts) and
  // from any loaded explore detail rows. Respect user dismissals.
  useEffect(() => {
    if (!parentSessionId) return;
    const discovered = discoverCapsulesFromMessages(parentSessionId, messages);
    // Detail fallback for old stubs without subagent facts.
    for (const detail of Object.values(exploreDetails)) {
      if (!detail.rows?.length) continue;
      const resultsByCallId = new Map<
        string,
        { content?: string; toolStatus?: string; meta?: Record<string, unknown> }
      >();
      for (const m of detail.rows) {
        if (m.type === "tool_result" && m.toolCallId) {
          resultsByCallId.set(m.toolCallId, {
            content: m.content,
            toolStatus: m.toolStatus,
            meta: m.toolData ?? m.metadata,
          });
        }
      }
      for (const m of detail.rows) {
        if (m.type !== "tool_call" || !isSubagentDispatchTool(m.toolName)) continue;
        if (!parseSubagentTargetFromCall(m.content ?? "", m.toolName)) continue;
        const result = m.toolCallId ? resultsByCallId.get(m.toolCallId) : undefined;
        if (!result) continue;
        const parsed = resolveInProcessSubagentRef(result.content, result.meta);
        if (!parsed?.sessionId) continue;
        discovered.push({
          name: parsed.name,
          childSessionId: parsed.sessionId,
          summary: parsed.reply.trim(),
          parentSessionId,
          liveStatus:
            result.toolStatus === "error" || parsed.failed ? "failed" : "idle",
        });
      }
    }
    const pinnedSessions = new Set(
      (useSubagentCapsuleStore.getState().agents[agentId]?.byParent[
        parentSessionId
      ] ?? []).map((c) => c.childSessionId),
    );
    for (const c of discovered) {
      if (pinnedSessions.has(c.childSessionId)) continue;
      if (isCapsuleDismissed(agentId, parentSessionId, c.name, c.childSessionId))
        continue;
      // History hydration: no Runtime pin — these children are already
      // finished, and pinning every one of them leaks `capsule_refs`.
      openCapsule(agentId, c, { activate: false, notify: false });
      pinnedSessions.add(c.childSessionId);
    }
  }, [
    agentId,
    parentSessionId,
    messages,
    exploreDetails,
    dismissed,
    openCapsule,
  ]);

  const phase = getProcessingPhase(sessionStatus);
  const flightName = inFlightSubagentName(messages);

  // While sync intent_send is in flight, poll Runtime for the child session
  // id (bound at deliver, before the tool result). Pin the capsule so the
  // user can open the live readonly transcript mid-turn — Cursor-style.
  // Bounded: a dangling tool_call (stopped / crashed / reloaded turn never
  // writes its tool_result) must not poll Runtime for the life of the view.
  // Mirror the phase in an effect, never during render: a discarded concurrent
  // render would otherwise leave the ref holding a phase that never committed,
  // which `shouldStopInFlightPoll` would read as the real one.
  const phaseRef = useRef(phase);
  useEffect(() => {
    phaseRef.current = phase;
  }, [phase]);
  useEffect(() => {
    if (!parentSessionId || !flightName) return;
    let cancelled = false;
    let stopped = false;
    let timer: number | null = null;
    let attempts = 0;
    const stop = () => {
      stopped = true;
      if (timer !== null) {
        window.clearInterval(timer);
        timer = null;
      }
    };
    const tick = async () => {
      if (stopped) return;
      attempts += 1;
      const { ok, rows } = await fetchInFlightSubagents(agentId, parentSessionId);
      if (cancelled || stopped) return;
      for (const row of rows) {
        if (
          isCapsuleDismissed(agentId, parentSessionId, row.name, row.session_id)
        )
          continue;
        // The live path: this is the one that takes the Runtime pin.
        openCapsule(
          agentId,
          {
            name: row.name,
            childSessionId: row.session_id,
            summary: "",
            parentSessionId,
            liveStatus: row.live_status ?? "running",
          },
          { activate: false },
        );
      }
      if (
        shouldStopInFlightPoll({
          attempts,
          ok,
          rowCount: rows.length,
          phase: phaseRef.current,
        })
      ) {
        stop();
      }
    };
    // Interval first: the opening tick is async and may stop the poll before
    // this line, and a timer armed afterwards would leak past the stop.
    timer = window.setInterval(() => {
      void tick();
    }, 1000);
    void tick();
    return () => {
      cancelled = true;
      stop();
    };
  }, [agentId, parentSessionId, flightName, openCapsule]);

  const hasPendingCard = Object.values(pendingApproval).some((a) =>
    approvalMatchesSession(a, parentSessionId),
  );
  // Parent may stay tool_executing during sync intent_send; cards still land.
  const hasHumanWait = hasPendingCard || phase === "waiting_approval";
  /** Sync intent_send ⇒ at most one in-flight specialist; attribute wait to it. */
  const attentionName = hasHumanWait ? flightName : null;

  if (capsules.length === 0) return null;

  return (
    <div
      className="flex items-center gap-1.5 border-b border-black/[0.04] bg-chat-body px-3 py-1.5 dark:border-white/[0.06]"
      data-testid="subagent-capsule-bar"
    >
      <span className="mr-1 shrink-0 text-10 uppercase tracking-wide text-fg-quiet/70">
        {t("subagent.capsuleBarLabel")}
      </span>
      {capsules.map((c) => {
        const key = capsuleKey(c.parentSessionId, c.name, c.childSessionId);
        const label = subagentDisplayLabel(c.name, c.childSessionId, capsules);
        const active = activeKey === key;
        // Attribute mid-flight / wait only to instances that are themselves live —
        // same-name siblings that already finished stay idle.
        const status: SubagentLiveStatus | undefined =
          attentionName === c.name &&
          (c.liveStatus === "running" ||
            c.liveStatus === "waiting_approval" ||
            !c.liveStatus)
            ? "waiting_approval"
            : flightName === c.name &&
                (c.liveStatus === "running" || !c.liveStatus)
              ? "running"
              : c.liveStatus;
        const attention =
          status === "waiting_approval" ||
          (attentionName === c.name &&
            (c.liveStatus === "running" ||
              c.liveStatus === "waiting_approval" ||
              !c.liveStatus));
        return (
          <button
            key={key}
            type="button"
            className={cn(
              // Selected = global accent fill + white text; idle = grey solid pill.
              "group relative flex max-w-[10rem] items-center gap-1 rounded-full px-2.5 py-0.5 text-xs transition-colors",
              active
                ? "bg-accent-strong text-white"
                : attention
                  ? "bg-danger-solid/15 text-fg"
                  : "bg-black/5 text-text-tertiary hover:bg-black/8 hover:text-text-secondary dark:bg-white/8 dark:hover:bg-white/12",
            )}
            onClick={() => setActive(agentId, active ? null : key)}
            title={c.summary.slice(0, 200) || label}
            data-status={status ?? "idle"}
            data-attention={attention ? "true" : "false"}
            data-testid="subagent-capsule"
            data-label={label}
          >
            {attention && (
              <span
                className="absolute -right-0.5 -top-0.5 h-1.5 w-1.5 rounded-full bg-danger-solid"
                data-testid="subagent-capsule-attention-dot"
                aria-label={t("subagent.needsApproval")}
              />
            )}
            <span className="truncate">{label}</span>
            {status && status !== "idle" && (
              <span className="shrink-0 text-9 uppercase tracking-wide opacity-70">
                {status === "waiting_approval"
                  ? t("subagent.shortWaiting")
                  : status === "running"
                    ? t("subagent.shortRunning")
                    : t(`subagent.status${status.charAt(0).toUpperCase()}${status.slice(1)}`)}
              </span>
            )}
            <span
              role="button"
              tabIndex={0}
              className="rounded-full p-0.5 opacity-60 hover:bg-black/10 hover:text-danger hover:opacity-100 dark:hover:bg-white/10"
              onClick={(e) => {
                e.stopPropagation();
                closeCapsule(agentId, c.parentSessionId, c.name, c.childSessionId);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.stopPropagation();
                  closeCapsule(agentId, c.parentSessionId, c.name, c.childSessionId);
                }
              }}
              aria-label={t("subagent.closeCapsule", { name: label })}
            >
              <X size={10} />
            </span>
          </button>
        );
      })}
    </div>
  );
}
