/**
 * ADR-135 D12 U1 / D25: the execute surface's adapter onto `DelegationBubble`.
 *
 * A worker delegation is today only visible as an `intent_send(subagent:…)`
 * tool call in the parent's explore group — this file parses that pair into
 * the shared bubble props. The drawing itself is `DelegationBubble`; the chat
 * face will map its own delegation rows onto the same component.
 */
import { useEffect } from "react";
import { useAgentStore } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import { usePaneAgentId, usePaneSessionId } from "../../lib/chatPaneScope";
import { getProcessingPhase } from "../../lib/types";
import { DelegationBubble } from "./DelegationBubble";
import {
  parseInProcessSubagentResult,
  parseSubagentTargetFromCall,
  useSubagentCapsuleStore,
  type SubagentLiveStatus,
} from "../../stores/subagentCapsuleStore";

export interface SubagentJobCardProps {
  /** The pairing `intent_send` call id — a stable render key inside its block. */
  callId?: string;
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
  const selectedAgentId = usePaneAgentId();
  const agent = useAgentStore((s) =>
    selectedAgentId ? s.agents[selectedAgentId]?.meta : undefined,
  );
  const parentSessionId = usePaneSessionId();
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

  const summary = parsed?.reply.trim() ?? "";

  useEffect(() => {
    if (!name || !selectedAgentId || !parentSessionId) return;
    patchCapsule(selectedAgentId, parentSessionId, name, { liveStatus: status });
  }, [selectedAgentId, parentSessionId, name, status, patchCapsule]);

  if (!name || !selectedAgentId || !parentSessionId) return null;

  return (
    <DelegationBubble
      callee={`subagent:${name}`}
      state={status}
      summary={summary}
      avatar={{
        agentId: selectedAgentId,
        displayName: agent?.name,
        role: agent?.role,
        avatarUrl: agent?.avatar,
        builtinAvatarId: agent?.builtin_avatar ?? null,
        version: agent?.version,
      }}
      onOpen={
        parsed?.sessionId
          ? () =>
              openCapsule(selectedAgentId, {
                name: parsed.name,
                childSessionId: parsed.sessionId,
                summary: parsed.reply.trim(),
                parentSessionId,
                liveStatus: status,
              })
          : undefined
      }
    />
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
      ...(m.toolCallId ? { callId: m.toolCallId } : {}),
      callContent: m.content ?? "",
      resultContent: result?.content,
      isPending: !result,
      isError: result?.toolStatus === "error",
      isSuccess: result?.toolStatus === "success",
    });
  }
  return jobs;
}
