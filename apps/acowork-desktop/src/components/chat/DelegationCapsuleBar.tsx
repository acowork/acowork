/**
 * ADR-135 D12 U5/U6: secondary capsule strip under SessionTabBar.
 * Only capsules bound to the current parent exec session; never in openSessionIds.
 * U8: attention dot while a projected child card waits on the parent surface.
 */

import { X } from "lucide-react";
import { cn } from "../../lib/utils";
import {
  useSubagentCapsuleStore,
  parseSubagentTargetFromCall,
  NO_CAPSULES,
  NO_CAPSULES_BY_PARENT,
  type SubagentCapsule,
  type SubagentLiveStatus,
} from "../../stores/subagentCapsuleStore";
import { useChatStore } from "../../stores/chatStore";
import {
  getProcessingPhase,
  type ChatMessage,
  type ToolApprovalNeededEvent,
} from "../../lib/types";
import { useTranslation } from "../../i18n/useTranslation";

type Props = {
  agentId: string;
};

/** Stable fallback for the approval selector — a fresh `{}` re-renders forever. */
const EMPTY_APPROVALS: Record<string, ToolApprovalNeededEvent> = {};

function approvalMatchesSession(
  approval: ToolApprovalNeededEvent,
  currentSessionId?: string | null,
): boolean {
  if (approval.session_id === undefined || approval.session_id === null) return true;
  return approval.session_id === currentSessionId;
}

/** Name of the in-flight `intent_send(subagent:…)` under this parent, if any. */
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
    if (m.type !== "tool_call" || m.toolName !== "intent_send" || !m.toolCallId) continue;
    if (done.has(m.toolCallId)) continue;
    return parseSubagentTargetFromCall(m.content ?? "");
  }
  return null;
}

/**
 * Stable fallback for the message selector, for the same reason as
 * `NO_CAPSULES_BY_PARENT` — a fresh `[]` is a fresh snapshot every check.
 */
const NO_MESSAGES: ChatMessage[] = [];

export function DelegationCapsuleBar({ agentId }: Props) {
  const { t } = useTranslation();
  const parentSessionId = useChatStore((s) => s.agentStates[agentId]?.activeSessionId ?? null);
  const messages = useChatStore((s) => {
    if (!parentSessionId) return NO_MESSAGES;
    return s.agentStates[agentId]?.sessionStates[parentSessionId]?.messages ?? NO_MESSAGES;
  });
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
    (s) => s.agents[agentId]?.byParent ?? NO_CAPSULES_BY_PARENT,
  );
  const activeKey = useSubagentCapsuleStore((s) => s.agents[agentId]?.activeKey ?? null);
  const setActive = useSubagentCapsuleStore((s) => s.setActive);
  const closeCapsule = useSubagentCapsuleStore((s) => s.closeCapsule);

  const capsules: SubagentCapsule[] = parentSessionId
    ? (byParent[parentSessionId] ?? NO_CAPSULES)
    : NO_CAPSULES;

  const phase = getProcessingPhase(sessionStatus);
  const flightName = inFlightSubagentName(messages);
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
      className="flex items-center gap-1.5 border-b border-border/60 bg-surface-muted/40 px-3 py-1.5"
      data-testid="subagent-capsule-bar"
    >
      <span className="mr-1 shrink-0 text-10 uppercase tracking-wide text-fg-quiet">
        {t("subagent.capsuleBarLabel")}
      </span>
      {capsules.map((c) => {
        const key = `${c.parentSessionId}::${c.name}`;
        const active = activeKey === key;
        const status: SubagentLiveStatus | undefined =
          attentionName === c.name
            ? "waiting_approval"
            : flightName === c.name
              ? "running"
              : c.liveStatus;
        const attention = attentionName === c.name || status === "waiting_approval";
        return (
          <button
            key={key}
            type="button"
            className={cn(
              "group relative flex max-w-[10rem] items-center gap-1 rounded-full border px-2.5 py-0.5 text-xs transition-colors",
              active
                ? "border-accent bg-accent/10 text-accent"
                : attention
                  ? "border-danger/40 bg-danger/5 text-fg"
                  : "border-border bg-surface text-fg-quiet hover:border-accent/40 hover:text-fg",
            )}
            onClick={() => setActive(agentId, active ? null : key)}
            title={c.summary.slice(0, 200) || c.name}
            data-status={status ?? "idle"}
            data-attention={attention ? "true" : "false"}
          >
            {attention && (
              <span
                className="absolute -right-0.5 -top-0.5 h-1.5 w-1.5 rounded-full bg-danger-solid"
                data-testid="subagent-capsule-attention-dot"
                aria-label={t("subagent.needsApproval")}
              />
            )}
            <span className="truncate">{c.name}</span>
            {status && status !== "idle" && (
              <span className="shrink-0 text-9 uppercase tracking-wide text-fg-quiet opacity-70">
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
              className="rounded-full p-0.5 opacity-60 hover:bg-danger/10 hover:text-danger hover:opacity-100"
              onClick={(e) => {
                e.stopPropagation();
                closeCapsule(agentId, c.parentSessionId, c.name);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.stopPropagation();
                  closeCapsule(agentId, c.parentSessionId, c.name);
                }
              }}
              aria-label={t("subagent.closeCapsule", { name: c.name })}
            >
              <X size={10} />
            </span>
          </button>
        );
      })}
    </div>
  );
}
