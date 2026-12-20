/**
 * ADR-135 D12 U1: parent-transcript entry for one in-process `subagent:` turn.
 *
 * Layout mirrors async shell-job cards: a title/status row, then a bordered
 * card body. Rendered **outside** the Explore fold so the specialist is not
 * buried inside "Explored (N steps)".
 */
import { useEffect } from "react";
import { Bot } from "lucide-react";
import { cn } from "../../lib/utils";
import { CHAT_INDENT_CSS } from "./blockLayout";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import { getProcessingPhase } from "../../lib/types";
import { useTranslation } from "../../i18n/useTranslation";
import {
  isCapsuleDismissed,
  isSubagentDispatchTool,
  parseSubagentTargetFromCall,
  resolveInProcessSubagentRef,
  subagentDisplayLabel,
  useSubagentCapsuleStore,
  type SubagentLiveStatus,
} from "../../stores/subagentCapsuleStore";

const TITLE_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.9)";
const BODY_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.85)";

export interface SubagentJobCardProps {
  callContent: string;
  /** Backend tool name (`subagent_send` or legacy `intent_send`). */
  toolName?: string;
  resultContent?: string;
  resultMeta?: Record<string, unknown> | null;
  isPending: boolean;
  isError: boolean;
  isSuccess: boolean;
}

export function SubagentJobCard({
  callContent,
  toolName,
  resultContent,
  resultMeta,
  isPending,
  isError,
  isSuccess,
}: SubagentJobCardProps) {
  const { t } = useTranslation();
  const selectedAgentId = useAgentStore((s) => s.selectedAgentId);
  const parentSessionId = useChatStore((s) =>
    selectedAgentId ? s.agentStates[selectedAgentId]?.activeSessionId ?? null : null,
  );
  const sessionStatus = useChatStore((s) => {
    if (!selectedAgentId || !parentSessionId) return null;
    return s.agentStates[selectedAgentId]?.sessionStates[parentSessionId]?.sessionStatus ?? null;
  });
  const pendingApproval = useChatStore((s) => {
    if (!selectedAgentId || !parentSessionId) return null;
    return s.agentStates[selectedAgentId]?.sessionStates[parentSessionId]?.pendingApproval ?? null;
  });
  const openCapsule = useSubagentCapsuleStore((s) => s.openCapsule);
  const patchCapsule = useSubagentCapsuleStore((s) => s.patchCapsule);
  const pinnedCapsules = useSubagentCapsuleStore((s) => {
    if (!selectedAgentId || !parentSessionId) return null;
    return s.agents[selectedAgentId]?.byParent[parentSessionId] ?? null;
  });

  const fromCall = parseSubagentTargetFromCall(callContent, toolName);
  const parsed = resolveInProcessSubagentRef(resultContent, resultMeta);
  const name = parsed?.name ?? fromCall;
  if (!name || !selectedAgentId || !parentSessionId) return null;

  // Mid-flight: prefer this card's own session_id; fall back to a same-name
  // running pin only when the tool result has not landed yet.
  const pinnedForCall =
    (parsed?.sessionId
      ? pinnedCapsules?.find(
          (c) => c.name === name && c.childSessionId === parsed.sessionId,
        )
      : null) ??
    (isPending
      ? pinnedCapsules?.find(
          (c) =>
            c.name === name &&
            (c.liveStatus === "running" || c.liveStatus === "waiting_approval"),
        )
      : null) ??
    null;

  const hasProjectedCard =
    !!pendingApproval && Object.keys(pendingApproval).length > 0;
  const phase = getProcessingPhase(sessionStatus);

  let status: SubagentLiveStatus = "idle";
  if (isError || parsed?.failed) status = "failed";
  else if (isPending) {
    status =
      hasProjectedCard || phase === "waiting_approval"
        ? "waiting_approval"
        : "running";
  } else if (isSuccess) status = "idle";

  const needsAttention = status === "waiting_approval";
  const summary = parsed?.reply.trim().slice(0, 240) ?? "";
  const childSessionId = parsed?.sessionId ?? pinnedForCall?.childSessionId;
  const canOpen = !!childSessionId;
  const reply = parsed?.reply.trim() ?? "";
  const siblings = pinnedCapsules ?? [];
  const label = childSessionId
    ? subagentDisplayLabel(name, childSessionId, siblings)
    : name;

  // Pin to the secondary bar as soon as the child session id is known — do
  // not steal focus from the parent transcript (activate: false). Skip when
  // the user explicitly closed THIS child under the parent; a new child with
  // the same specialist name is not dismissed by that.
  useEffect(() => {
    if (!childSessionId) return;
    if (isCapsuleDismissed(selectedAgentId, parentSessionId, name, childSessionId))
      return;
    openCapsule(
      selectedAgentId,
      {
        name,
        childSessionId,
        summary: reply,
        parentSessionId,
        liveStatus: status,
      },
      // Only the live turn takes a Runtime reclaim pin; a card rebuilt from a
      // finished turn (history hydration) must not pin anything (D13 leak).
      { activate: false, notify: isPending },
    );
  }, [
    selectedAgentId,
    parentSessionId,
    name,
    childSessionId,
    reply,
    status,
    isPending,
    openCapsule,
  ]);

  useEffect(() => {
    if (!childSessionId) return;
    patchCapsule(selectedAgentId, parentSessionId, name, childSessionId, {
      liveStatus: status,
    });
  }, [
    selectedAgentId,
    parentSessionId,
    name,
    childSessionId,
    status,
    patchCapsule,
  ]);

  const bodyText = isPending
    ? needsAttention
      ? t("subagent.bodyWaitingApproval")
      : t("subagent.bodyRunning")
    : summary ||
      (status === "failed"
        ? t("subagent.bodyFailed")
        : canOpen
          ? t("subagent.bodyOpenTranscript")
          : t("subagent.bodyFailed"));

  return (
    <div
      className="mb-1.5 mt-1"
      style={{ marginLeft: CHAT_INDENT_CSS }}
      data-testid="subagent-job-card"
      data-status={status}
      data-attention={needsAttention ? "true" : "false"}
    >
      {/* Title / status row — same voice as Pending Jobs / shell completion. */}
      <div
        className="flex items-center gap-1.5 text-text-tertiary"
        style={{ fontSize: TITLE_FONT_SIZE }}
      >
        <Bot className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        <span className="truncate font-medium text-text-secondary">
          subagent:{label}
        </span>
        <span
          className={cn(
            "shrink-0 rounded px-1 py-px text-10",
            needsAttention
              ? "bg-danger/15 text-danger"
              : status === "running"
                ? "bg-warning/15 text-warning"
                : status === "failed"
                  ? "bg-danger/10 text-danger"
                  : "bg-surface-muted text-fg-quiet",
          )}
        >
          {t(`subagent.status${status.charAt(0).toUpperCase()}${status.slice(1)}`)}
        </span>
        {needsAttention ? (
          <span
            className="h-1.5 w-1.5 shrink-0 rounded-full bg-danger-solid"
            data-testid="subagent-bubble-attention-dot"
            aria-label={t("subagent.needsApproval")}
          />
        ) : null}
      </div>

      {/* Card body */}
      <button
        type="button"
        disabled={!canOpen}
        className={cn(
          "mt-1.5 flex w-fit max-w-md flex-col rounded-md border px-3 py-2 text-left transition-colors",
          needsAttention
            ? "border-danger/50 bg-danger/5 ring-1 ring-danger/30"
            : "border-border-outer bg-surface-subtle hover:bg-[var(--color-accent)]/10 dark:bg-zinc-800/30 dark:hover:bg-[var(--color-accent)]/10",
          !canOpen && "cursor-default opacity-90",
        )}
        style={{ fontSize: BODY_FONT_SIZE }}
        data-testid="subagent-light-bubble"
        onClick={() => {
          if (!childSessionId) return;
          openCapsule(selectedAgentId, {
            name,
            childSessionId,
            summary: reply,
            parentSessionId,
            liveStatus: status,
          });
        }}
      >
        <span className="line-clamp-1 text-text-secondary">{bodyText}</span>
      </button>
    </div>
  );
}

/** Pair each specialist dispatch call with its result inside an explore group. */
export function collectSubagentJobsFromExploreItems(
  items: {
    type: string;
    toolName?: string;
    toolCallId?: string;
    content?: string;
    toolStatus?: string;
    toolData?: Record<string, unknown>;
    metadata?: Record<string, unknown>;
  }[],
): SubagentJobCardProps[] {
  const resultsByCallId = new Map<
    string,
    { content?: string; toolStatus?: string; meta?: Record<string, unknown> }
  >();
  for (const m of items) {
    if (m.type === "tool_result" && m.toolCallId) {
      resultsByCallId.set(m.toolCallId, {
        content: m.content,
        toolStatus: m.toolStatus,
        meta: m.toolData ?? m.metadata,
      });
    }
  }

  const jobs: SubagentJobCardProps[] = [];
  for (const m of items) {
    if (m.type !== "tool_call" || !isSubagentDispatchTool(m.toolName)) continue;
    const name = parseSubagentTargetFromCall(m.content ?? "", m.toolName);
    if (!name) continue;
    const result = m.toolCallId ? resultsByCallId.get(m.toolCallId) : undefined;
    jobs.push({
      callContent: m.content ?? "",
      toolName: m.toolName,
      resultContent: result?.content,
      resultMeta: result?.meta ?? null,
      isPending: !result,
      isError: result?.toolStatus === "error",
      isSuccess: result?.toolStatus === "success",
    });
  }
  return jobs;
}

/**
 * History `explore_stub` path: build job cards from forwarded ADR-135 facts
 * when the stub's raw rows are not yet (or ever) expanded into `items`.
 */
export function collectSubagentJobsFromStubFacts(
  facts: Record<string, unknown>[] | undefined,
): SubagentJobCardProps[] {
  if (!facts?.length) return [];
  const jobs: SubagentJobCardProps[] = [];
  const seen = new Set<string>();
  for (const fact of facts) {
    const name =
      typeof fact.subagent_name === "string" ? fact.subagent_name.trim() : "";
    const sessionId =
      typeof fact.subagent_session_id === "string"
        ? fact.subagent_session_id.trim()
        : "";
    if (!name || !sessionId) continue;
    if (fact.delivery !== undefined && fact.delivery !== "in-process") continue;
    if (seen.has(sessionId)) continue;
    seen.add(sessionId);
    const failed = fact.failed === true;
    jobs.push({
      callContent: JSON.stringify({ target: name }),
      toolName: "subagent_send",
      resultContent: undefined,
      resultMeta: {
        subagent_name: name,
        subagent_session_id: sessionId,
        subagent_conversation_id: fact.subagent_conversation_id,
        delivery: "in-process",
        failed,
      },
      isPending: false,
      isError: failed,
      isSuccess: !failed,
    });
  }
  return jobs;
}
