/**
 * ADR-135 D25: chat → execute adapter onto `DelegationBubble`.
 *
 * The chat host's `intent_send` (no specialist target) returns an async
 * receipt `{ delivery, session_id, round_id }`. Per product choice we wait
 * for that tool_result before drawing — the bubble is clickable on first
 * paint (jumps to the primary Execute Session tab). Live status follows
 * the execute session's `session_state`; summary is its latest assistant
 * text when present.
 *
 * `execution_round` rows (when present) still fold into `ChatRunBubble`;
 * callers dedupe by `execSessionId` so the same session is not drawn twice.
 */
import { useEffect, useMemo, useState } from "react";
import { DelegationBubble } from "./DelegationBubble";
import { useAgentStore } from "../../stores/agentStore";
import { convertConversationEntry, useChatStore } from "../../stores/chatStore";
import {
  getProcessingPhase,
  type ChatMessage,
  type ConversationEntry,
} from "../../lib/types";
import {
  fetchSubagentMessages,
  parseChatExecuteIntentResult,
  parseSubagentTargetFromCall,
  type SubagentLiveStatus,
} from "../../stores/subagentCapsuleStore";

/** Stable empty for zustand selectors — never `?? []` (identity loop). */
const NO_MESSAGES: ChatMessage[] = [];

export interface ChatExecuteJob {
  sessionId: string;
  roundId?: string;
  /** tool_result reported an error — bubble stays failed even if session idled. */
  isError: boolean;
}

export interface ChatExecuteJobCardProps {
  agentId: string;
  job: ChatExecuteJob;
  /** Jump to the primary Execute Session tab. */
  onOpen: (agentId: string, execSessionId: string, label?: string) => void;
}

function liveStatusFromSession(
  sessionStatus: Parameters<typeof getProcessingPhase>[0],
  isError: boolean,
): SubagentLiveStatus {
  if (isError) return "failed";
  const phase = getProcessingPhase(sessionStatus);
  if (phase === "waiting_approval") return "waiting_approval";
  if (phase === "idle" || phase === "paused") return "idle";
  return "running";
}

/** Latest non-empty assistant body in the execute session's message window. */
function latestAssistantSummary(
  messages: { type?: string; role?: string; content?: string }[],
): string {
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const m = messages[i];
    if (m?.type === "assistant" || m?.role === "assistant") {
      const body = m.content?.trim() ?? "";
      if (body) return body;
    }
  }
  return "";
}

export function ChatExecuteJobCard({
  agentId,
  job,
  onOpen,
}: ChatExecuteJobCardProps) {
  const agent = useAgentStore((s) => s.agents[agentId]?.meta);
  // Cold-load: `fetchSessionState` covers session_state / usage; a short
  // tail `loadSessionMessages` fills the summary. Skip the message pull when
  // this session is already the active exec tab — that path owns the load
  // controller and a second call would abort it.
  useEffect(() => {
    const store = useChatStore.getState();
    void store.fetchSessionState(agentId, job.sessionId);
    const agentState = store.agentStates[agentId];
    if (agentState?.activeSessionId === job.sessionId) return;
    const cached = agentState?.sessionStates[job.sessionId]?.messages;
    if (cached && cached.length > 0) return;
    void store.loadSessionMessages(agentId, job.sessionId, undefined, 20);
  }, [agentId, job.sessionId]);
  const sessionStatus = useChatStore(
    (s) =>
      s.agentStates[agentId]?.sessionStates[job.sessionId]?.sessionStatus ??
      null,
  );
  // Stable empty: a fresh `[]` here re-renders forever when the exec
  // session is not yet in sessionStates (first paint / cold history).
  const messages = useChatStore(
    (s) =>
      s.agentStates[agentId]?.sessionStates[job.sessionId]?.messages ??
      NO_MESSAGES,
  );
  const status = liveStatusFromSession(sessionStatus, job.isError);
  const summary = latestAssistantSummary(messages);

  return (
    <div className="px-4 py-1">
      <DelegationBubble
        callee="execute"
        state={status}
        summary={summary}
        avatar={{
          agentId,
          displayName: agent?.name,
          role: agent?.role,
          avatarUrl: agent?.avatar,
          builtinAvatarId: agent?.builtin_avatar ?? null,
          version: agent?.version,
        }}
        onOpen={() => onOpen(agentId, job.sessionId, summary || undefined)}
      />
    </div>
  );
}

/**
 * Pair each chat→execute `intent_send` with its tool_result.
 * Only emits a job once the result exists (and carries `session_id`) —
 * no unclickable pending bubble. Specialist / gateway targets are skipped.
 */
export function collectChatExecuteJobsFromMessages(
  messages: {
    type?: string;
    toolName?: string;
    toolCallId?: string;
    content?: string;
    toolStatus?: string;
  }[],
): ChatExecuteJob[] {
  const resultsByCallId = new Map<
    string,
    { content?: string; toolStatus?: string }
  >();
  for (const m of messages) {
    if (m.type === "tool_result" && m.toolCallId) {
      resultsByCallId.set(m.toolCallId, {
        content: m.content,
        toolStatus: m.toolStatus,
      });
    }
  }

  const seen = new Set<string>();
  const jobs: ChatExecuteJob[] = [];
  for (const m of messages) {
    if (m.type !== "tool_call" || m.toolName !== "intent_send") continue;
    // Specialist target → SubagentJobCard on the execute surface, not here.
    if (parseSubagentTargetFromCall(m.content ?? "")) continue;
    if (!m.toolCallId) continue;
    const result = resultsByCallId.get(m.toolCallId);
    if (!result) continue; // wait for tool_result
    const parsed = parseChatExecuteIntentResult(result.content ?? "");
    if (!parsed) continue;
    if (seen.has(parsed.sessionId)) continue;
    seen.add(parsed.sessionId);
    jobs.push({
      sessionId: parsed.sessionId,
      roundId: parsed.roundId,
      isError: result.toolStatus === "error",
    });
  }
  return jobs;
}

/**
 * Subscribe to one chat-host session and draw its execute-delegation bubbles.
 * Used by 1:1 and group chat surfaces so each host keeps its own zustand
 * selector (stable message-array identity) instead of rebuilding a bag.
 */
export function ChatExecuteJobsFromHost({
  agentId,
  hostSessionId,
  excludeSessionIds,
  onOpen,
}: {
  agentId: string;
  hostSessionId: string | null | undefined;
  /** Exec sessions already drawn as `ChatRunBubble` from `execution_round`. */
  excludeSessionIds?: ReadonlySet<string>;
  onOpen: (agentId: string, execSessionId: string, label?: string) => void;
}) {
  // Chat host transcript is under the chat subagent SessionManager — the
  // primary `/sessions/{sid}/messages` path 404s, so we must use
  // `…/subagents/chat/sessions/{sid}/messages` (same hop as ChildSessionView).
  // Relying on chatStore.sessionStates[hostSid] left capsules permanently
  // empty: hydrate only pulled session_state, and MQTT never filled the host.
  const [hostMessages, setHostMessages] = useState<ChatMessage[]>(NO_MESSAGES);

  useEffect(() => {
    if (!hostSessionId) {
      setHostMessages(NO_MESSAGES);
      return;
    }
    let cancelled = false;
    const timerBox: { id: ReturnType<typeof setInterval> | null } = { id: null };
    const load = async (): Promise<boolean> => {
      const page = await fetchSubagentMessages(agentId, "chat", hostSessionId);
      if (cancelled) return false;
      if (!page) {
        setHostMessages(NO_MESSAGES);
        return false;
      }
      const converted = (page.messages as ConversationEntry[])
        .map((e) => convertConversationEntry(e, agentId))
        .filter((m): m is ChatMessage => m !== null);
      setHostMessages(converted.length > 0 ? converted : NO_MESSAGES);
      return collectChatExecuteJobsFromMessages(converted).length > 0;
    };
    void load().then((hasJobs) => {
      if (cancelled || hasJobs) return;
      // Intent_send often finishes after the host UUID first resolves; poll
      // briefly for a receipt, then stop (ChatExecuteJobCard owns live status).
      // Cap so a host that never dispatches does not hammer the endpoint.
      let attempts = 0;
      const maxAttempts = 24; // ~60s at 2.5s
      timerBox.id = setInterval(() => {
        attempts += 1;
        void load().then((found) => {
          if ((found || attempts >= maxAttempts) && timerBox.id) {
            clearInterval(timerBox.id);
            timerBox.id = null;
          }
        });
      }, 2500);
    });
    return () => {
      cancelled = true;
      if (timerBox.id) clearInterval(timerBox.id);
    };
  }, [agentId, hostSessionId]);

  const jobs = useMemo(() => {
    const all = collectChatExecuteJobsFromMessages(hostMessages);
    if (!excludeSessionIds || excludeSessionIds.size === 0) return all;
    return all.filter((job) => !excludeSessionIds.has(job.sessionId));
  }, [hostMessages, excludeSessionIds]);

  if (jobs.length === 0) return null;
  return (
    <>
      {jobs.map((job) => (
        <ChatExecuteJobCard
          key={`chat-exec-${agentId}-${job.sessionId}`}
          agentId={agentId}
          job={job}
          onOpen={onOpen}
        />
      ))}
    </>
  );
}
