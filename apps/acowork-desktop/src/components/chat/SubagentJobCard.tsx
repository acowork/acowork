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
  parseInProcessSubagentResult,
  parseSubagentTargetFromCall,
  useSubagentCapsuleStore,
  type SubagentLiveStatus,
} from "../../stores/subagentCapsuleStore";

const TITLE_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.9)";
const BODY_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.85)";

export interface SubagentJobCardProps {
  callContent: string;
  resultContent?: string;
  isPending: boolean;
  isError: boolean;
  isSuccess: boolean;
}

export function SubagentJobCard({
  callContent,
  resultContent,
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

  const fromCall = parseSubagentTargetFromCall(callContent);
  const parsed = resultContent ? parseInProcessSubagentResult(resultContent) : null;
  const name = parsed?.name ?? fromCall;
  if (!name || !selectedAgentId || !parentSessionId) return null;

  const hasProjectedCard =
    !!pendingApproval && Object.keys(pendingApproval).length > 0;
  const phase = getProcessingPhase(sessionStatus);

  let status: SubagentLiveStatus = "idle";
  if (isError) status = "failed";
  else if (isPending) {
    status =
      hasProjectedCard || phase === "waiting_approval"
        ? "waiting_approval"
        : "running";
  } else if (isSuccess) status = "idle";

  const needsAttention = status === "waiting_approval";
  const summary = parsed?.reply.trim().slice(0, 240) ?? "";
  const canOpen = !!parsed?.sessionId;

  useEffect(() => {
    patchCapsule(selectedAgentId, parentSessionId, name, { liveStatus: status });
  }, [selectedAgentId, parentSessionId, name, status, patchCapsule]);

  const bodyText = isPending
    ? needsAttention
      ? t("subagent.bodyWaitingApproval")
      : t("subagent.bodyRunning")
    : summary || (isError ? t("subagent.bodyFailed") : t("subagent.bodyOpenTranscript"));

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
          subagent:{name}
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
          if (!parsed) return;
          openCapsule(selectedAgentId, {
            name: parsed.name,
            childSessionId: parsed.sessionId,
            summary: parsed.reply.trim(),
            parentSessionId,
            liveStatus: status,
          });
        }}
      >
        <span className="line-clamp-3 text-text-secondary">{bodyText}</span>
      </button>
    </div>
  );
}

/** Pair each `intent_send(subagent:…)` call with its result inside an explore group. */
export function collectSubagentJobsFromExploreItems(
  items: { type: string; toolName?: string; toolCallId?: string; content?: string; toolStatus?: string }[],
): SubagentJobCardProps[] {
  const resultsByCallId = new Map<string, { content?: string; toolStatus?: string }>();
  for (const m of items) {
    if (m.type === "tool_result" && m.toolCallId) {
      resultsByCallId.set(m.toolCallId, {
        content: m.content,
        toolStatus: m.toolStatus,
      });
    }
  }

  const jobs: SubagentJobCardProps[] = [];
  for (const m of items) {
    if (m.type !== "tool_call" || m.toolName !== "intent_send") continue;
    const name = parseSubagentTargetFromCall(m.content ?? "");
    if (!name) continue;
    const result = m.toolCallId ? resultsByCallId.get(m.toolCallId) : undefined;
    jobs.push({
      callContent: m.content ?? "",
      resultContent: result?.content,
      isPending: !result,
      isError: result?.toolStatus === "error",
      isSuccess: result?.toolStatus === "success",
    });
  }
  return jobs;
}
