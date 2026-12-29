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
import type { TranscriptItem } from "../../lib/chatTranscript";

/** Stable empty for zustand selectors — never `?? []` (identity loop). */
const NO_MESSAGES: ChatMessage[] = [];

export interface ChatExecuteJob {
  sessionId: string;
  roundId?: string;
  /** tool_result reported an error — bubble stays failed even if session idled. */
  isError: boolean;
  /** When the delegation was made — its `intent_send` call row's timestamp,
   *  epoch **ms** (the Runtime log's clock). This is what places the bubble at
   *  its own turn instead of the tail; `groupJobsByAnchor` converts it to the
   *  transcript rows' seconds. */
  anchorTs?: number;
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
    timestamp?: number;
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
      ...(typeof m.timestamp === "number" ? { anchorTs: m.timestamp } : {}),
    });
  }
  return jobs;
}

/**
 * The time an item draws on, in **Unix seconds** — the Chat log's own clock
 * (`SessionMessage.ts`, the user service; the surfaces format it as
 * `row.ts * 1000`). A job's `anchorTs` is epoch **milliseconds** (a Runtime log
 * row's `ts` parsed with `new Date`), so the two only compare after conversion:
 * `seconds <= milliseconds` is true for every row, which anchored every
 * delegation on the newest item and kept the card sinking with the transcript.
 */
function itemTs(item: TranscriptItem): number {
  return item.kind === "run" ? item.anchorRow.ts : item.row.ts;
}

export interface AnchoredJobs {
  /** Jobs bucketed under the item whose turn made the delegation. */
  byItem: Map<TranscriptItem, ChatExecuteJob[]>;
  /** Jobs older than every loaded row (their turn is above the window) or
   *  carrying no timestamp — the only ones left at the tail. */
  tail: ChatExecuteJob[];
}

/**
 * Place each delegation at the END of its own turn: the last transcript item
 * that predates the `intent_send` call.
 *
 * Rendering them all below the list (the old shape) pinned a finished
 * delegation under the newest message forever — it sank one row further down
 * with every message the human sent, reading as this turn's card.
 */
export function groupJobsByAnchor(
  items: TranscriptItem[],
  jobs: ChatExecuteJob[],
): AnchoredJobs {
  const byItem = new Map<TranscriptItem, ChatExecuteJob[]>();
  const tail: ChatExecuteJob[] = [];
  if (jobs.length === 0) return { byItem, tail };
  if (items.length === 0) return { byItem, tail: [...jobs] };
  for (const job of jobs) {
    let anchor: TranscriptItem | undefined;
    if (job.anchorTs !== undefined) {
      const at = job.anchorTs / 1000; // ms → the row clock's seconds
      for (let i = items.length - 1; i >= 0; i -= 1) {
        if (itemTs(items[i]!) <= at) {
          anchor = items[i];
          break;
        }
      }
    }
    if (!anchor) {
      tail.push(job);
      continue;
    }
    const bucket = byItem.get(anchor);
    if (bucket) bucket.push(job);
    else byItem.set(anchor, [job]);
  }
  return { byItem, tail };
}

/** Stable empty job list — a fresh `[]` per render would re-bucket forever. */
const NO_JOBS: ChatExecuteJob[] = [];

/**
 * Read one chat-host session's execute-delegation jobs.
 *
 * Split out of the drawing component so a surface can place each bubble at its
 * own turn (`groupJobsByAnchor`) instead of stacking them all below the list.
 */
export function useChatExecuteJobs(
  agentId: string,
  hostSessionId: string | null | undefined,
  /** Exec sessions already drawn as `ChatRunBubble` from `execution_round`. */
  excludeSessionIds?: ReadonlySet<string>,
): ChatExecuteJob[] {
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
    const kept =
      !excludeSessionIds || excludeSessionIds.size === 0
        ? all
        : all.filter((job) => !excludeSessionIds.has(job.sessionId));
    return kept.length > 0 ? kept : NO_JOBS;
  }, [hostMessages, excludeSessionIds]);
  return jobs;
}

/**
 * Draw every execute-delegation bubble this host made, stacked at the tail.
 *
 * Kept for surfaces that have not moved to per-turn placement yet; a Chat
 * surface calls `useChatExecuteJobs` + `groupJobsByAnchor` instead, so a
 * finished delegation stays under the message that made it.
 */
export function ChatExecuteJobsFromHost({
  agentId,
  hostSessionId,
  excludeSessionIds,
  onOpen,
}: {
  agentId: string;
  hostSessionId: string | null | undefined;
  excludeSessionIds?: ReadonlySet<string>;
  onOpen: (agentId: string, execSessionId: string, label?: string) => void;
}) {
  const jobs = useChatExecuteJobs(agentId, hostSessionId, excludeSessionIds);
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
