/**
 * ADR-135 D25 revision: a chat→execute delegation is drawn as transcript
 * EVENTS, not as a session's current state.
 *
 * The old card collected "the exec session's latest state" and hung it at a
 * historical position — so a second delegation to the same session showed the
 * new result under the old turn (and the timestamp anchor that tried to place
 * it compared a Runtime log's milliseconds with a chat row's seconds). A card
 * is now one thing that happened, and it carries only its own facts:
 *
 *   dispatched  the host's `intent_send` call         (「已派发任务」)
 *   done/failed the receipt came back                 (「已完成」/「未完成」+ 摘要)
 *
 * Placement is by ROW IDENTITY. The host log (`{…}/subagents/chat/sessions/
 * {sid}/messages`) and the chat transcript are two different logs whose only
 * common key is the id of the chat row that opened the turn: the host turn's
 * inbound message id IS that row's `message_id`, and the host log keeps it as
 * its user entry's `id`. An event whose row is not in the loaded window has no
 * place on the transcript and is simply not drawn — never stacked at the tail.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { cn } from "../../lib/utils";
import { AVATAR_CSS, FIXED_RADIUS_CLASS } from "../../lib/ui-styles";
import { CHAT_INDENT_CSS } from "./blockLayout";
import { bubbleShapeClass } from "./bubbleShape";
import { AgentAvatar } from "../common/AgentAvatar";
import { formatClockTime } from "../../lib/formatTime";
import { useTranslation } from "../../i18n/useTranslation";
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
} from "../../stores/subagentCapsuleStore";
import type { TranscriptItem } from "../../lib/chatTranscript";

const BODY_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.85)";

/** Stable empty for zustand selectors — never `?? []` (identity loop). */
const NO_MESSAGES: ChatMessage[] = [];
/** Stable empty event list — a fresh `[]` per render re-buckets forever. */
const NO_EVENTS: ChatExecuteEvent[] = [];
const NO_HOSTS: HostLog[] = [];

export type ChatExecuteEventKind = "dispatched" | "done" | "failed";

export interface ChatExecuteEvent {
  /** The bot that ran the delegation (header face + name). */
  agentId: string;
  /** The `intent_send` call id — one delegation, one id. Grouping + render key. */
  callId: string;
  kind: ChatExecuteEventKind;
  /** When it happened — the host log's own clock, epoch **ms**. Display only:
   *  nothing is placed by comparing it with a chat row's Unix seconds. */
  atMs?: number;
  /** The execute session this delegation opened; absent → not clickable. */
  sessionId?: string;
  /** The receipt's own words (error results). The success summary comes from
   *  the execution session, filled in by the card. */
  summary?: string;
  /** `message_id` of the chat row that opened the turn — the anchor. */
  anchorRowId?: string;
}

/** One delegation = the events it produced, drawn as one group. */
export interface ChatExecuteEventGroup {
  key: string;
  agentId: string;
  callId: string;
  sessionId?: string;
  events: ChatExecuteEvent[];
}

const TAG_I18N: Record<ChatExecuteEventKind, string> = {
  dispatched: "chatExecEvent.dispatched",
  done: "chatExecEvent.done",
  failed: "chatExecEvent.failed",
};

const TAG_CLASS: Record<ChatExecuteEventKind, string> = {
  dispatched: "bg-pill-blue text-white",
  done: "bg-pill-green text-white",
  failed: "bg-pill-red text-white",
};

/**
 * Markdown → one line of prose: links keep their label, fences/markers go,
 * whitespace collapses — then cut. A card previews a receipt, never pastes it.
 */
export function receiptSummary(content: string, max = 140): string {
  const flat = (content ?? "")
    .replace(/```[a-zA-Z0-9_-]*\n?/g, "")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/`([^`]*)`/g, "$1")
    .replace(/^[ \t]*(?:[#>*-]+|\d+\.)[ \t]+/gm, "")
    .replace(/[*_~]+/g, "")
    .replace(/\s+/g, " ")
    .trim();
  if (flat.length <= max) return flat;
  return `${flat.slice(0, max - 1).trimEnd()}…`;
}

/** The host log row fields these events read. */
export interface HostRow {
  id?: string;
  type?: string;
  toolName?: string;
  toolCallId?: string;
  content?: string;
  toolStatus?: string;
  timestamp?: number;
}

/**
 * The events one chat host's log proves: each `intent_send` to the `execute`
 * destination gives a dispatch and its receipt. Specialist targets belong to
 * the execute surface, and a call with no result yet draws nothing.
 */
export function collectChatExecuteEvents(
  agentId: string,
  messages: HostRow[],
): ChatExecuteEvent[] {
  const results = new Map<string, HostRow>();
  for (const m of messages) {
    if (m.type === "tool_result" && m.toolCallId) results.set(m.toolCallId, m);
  }
  const events: ChatExecuteEvent[] = [];
  let anchorRowId: string | undefined;
  for (const m of messages) {
    // The host's inbound entry id IS the chat row's `message_id`
    // (`chat_inbound_idempotency_key` returns the row id) — the one key both
    // logs spell the same way.
    if (m.type === "user") {
      anchorRowId = m.id || undefined;
      continue;
    }
    if (m.type !== "tool_call" || m.toolName !== "intent_send") continue;
    if (parseSubagentTargetFromCall(m.content ?? "")) continue;
    if (!m.toolCallId) continue;
    const result = results.get(m.toolCallId);
    if (!result) continue;
    const isError = result.toolStatus === "error";
    const parsed = isError ? null : parseChatExecuteIntentResult(result.content ?? "");
    if (!isError && !parsed) continue;
    const base = { agentId, callId: m.toolCallId, anchorRowId };
    events.push({
      ...base,
      kind: "dispatched",
      ...(typeof m.timestamp === "number" ? { atMs: m.timestamp } : {}),
      ...(parsed ? { sessionId: parsed.sessionId } : {}),
    });
    events.push(
      isError
        ? {
            ...base,
            kind: "failed",
            ...(typeof result.timestamp === "number"
              ? { atMs: result.timestamp }
              : {}),
            summary: receiptSummary(result.content ?? ""),
          }
        : {
            ...base,
            kind: "done",
            sessionId: parsed!.sessionId,
            ...(typeof result.timestamp === "number"
              ? { atMs: result.timestamp }
              : {}),
          },
    );
  }
  return events;
}

/** The row a transcript item draws — the only thing an anchor may match. */
function anchorRowOf(item: TranscriptItem) {
  return item.kind === "run" ? item.anchorRow : item.row;
}

/**
 * Bucket each delegation's events under the transcript item that carries its
 * turn's row. Identity only: an event whose row is not loaded (still above the
 * pagination window, or a host turn no chat row opened) is dropped.
 *
 * A session that already draws a run block (`execution_round` row) keeps its
 * own bubble, so its events are dropped here instead of drawn twice.
 */
export function groupEventsByRow(
  items: TranscriptItem[],
  events: ChatExecuteEvent[],
): Map<TranscriptItem, ChatExecuteEventGroup[]> {
  const out = new Map<TranscriptItem, ChatExecuteEventGroup[]>();
  if (items.length === 0 || events.length === 0) return out;
  const covered = new Set<string>();
  const byRowId = new Map<string, TranscriptItem>();
  for (const item of items) {
    if (item.kind === "run") covered.add(item.execSessionId);
    const id = anchorRowOf(item).meta?.message_id;
    if (id) byRowId.set(id, item);
  }
  for (const ev of events) {
    if (!ev.anchorRowId) continue;
    if (ev.sessionId && covered.has(ev.sessionId)) continue;
    const item = byRowId.get(ev.anchorRowId);
    if (!item) continue;
    const groups = out.get(item) ?? [];
    const key = `${ev.agentId}:${ev.callId}`;
    const group = groups.find((g) => g.key === key);
    if (group) {
      group.events.push(ev);
      if (ev.sessionId) group.sessionId = ev.sessionId;
    } else {
      groups.push({
        key,
        agentId: ev.agentId,
        callId: ev.callId,
        ...(ev.sessionId ? { sessionId: ev.sessionId } : {}),
        events: [ev],
      });
    }
    out.set(item, groups);
  }
  return out;
}

/** Latest non-empty assistant answer in the execute session's message window —
 *  its text and when it was written (the completion card prints that clock). */
function latestAssistant(
  messages: { type?: string; role?: string; content?: string; timestamp?: number }[],
): { body: string; ts?: number } {
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const m = messages[i];
    if (m?.type === "assistant" || m?.role === "assistant") {
      const body = m.content?.trim() ?? "";
      if (body) return { body, ...(typeof m.timestamp === "number" ? { ts: m.timestamp } : {}) };
    }
  }
  return { body: "" };
}

/** One card as the human sees it. */
export interface EventCardView {
  kind: ChatExecuteEventKind;
  atMs?: number;
  body: string;
}

/** What the execution session's live facts say about an event. */
export interface EventCardContext {
  /** The run is over — or its state is unknown (see the caller). */
  over: boolean;
  /** The session's own name, the dispatch card's one line. */
  sessionTitle: string;
  /** The run's last answer, markdown-stripped (`receiptSummary`). */
  answerBody: string;
  /** When that answer was written, epoch ms. */
  answerTs?: number;
}

/**
 * Decide what one event prints, or `null` for "not yet".
 *
 * The receipt is an ack: a successful dispatch is only *done* once the run is
 * over, so the completion card waits for that. Its clock is the answer's, not
 * the receipt's — the receipt can land minutes before the work ends — and
 * `max` keeps a stale answer from a previous round from printing before the
 * call itself.
 */
export function eventCardView(
  ev: ChatExecuteEvent,
  ctx: EventCardContext,
): EventCardView | null {
  if (ev.kind === "done") {
    if (!ctx.over) return null;
    const atMs =
      ctx.answerTs === undefined
        ? ev.atMs
        : ev.atMs
          ? Math.max(ev.atMs, ctx.answerTs)
          : ctx.answerTs;
    return { kind: "done", ...(atMs === undefined ? {} : { atMs }), body: ev.summary ?? ctx.answerBody };
  }
  return {
    kind: ev.kind,
    ...(ev.atMs === undefined ? {} : { atMs: ev.atMs }),
    body: ev.kind === "dispatched" ? ctx.sessionTitle : (ev.summary ?? ""),
  };
}

export interface ChatExecuteEventGroupProps {
  group: ChatExecuteEventGroup;
  /** Open the delegation's execute session (the primary Session tab). */
  onOpen: (agentId: string, execSessionId: string, label?: string) => void;
}

/**
 * One delegation drawn where it happened: the bot's header, then one card per
 * event. The completion card waits for the run to be over — a receipt is an
 * ack, not a finish — and wears the failure tag when the receipt errored.
 */
export function ChatExecuteEventGroupView({
  group,
  onOpen,
}: ChatExecuteEventGroupProps) {
  const { t } = useTranslation();
  const { agentId, sessionId } = group;
  const agent = useAgentStore((s) => s.agents[agentId]?.meta);
  useEffect(() => {
    if (!sessionId) return;
    const store = useChatStore.getState();
    void store.fetchSessionState(agentId, sessionId);
    const agentState = store.agentStates[agentId];
    if (agentState?.activeSessionId === sessionId) return;
    const cached = agentState?.sessionStates[sessionId]?.messages;
    if (cached && cached.length > 0) return;
    void store.loadSessionMessages(agentId, sessionId, undefined, 20);
  }, [agentId, sessionId]);
  const sessionStatus = useChatStore(
    (s) =>
      s.agentStates[agentId]?.sessionStates[sessionId ?? ""]?.sessionStatus ??
      null,
  );
  const messages = useChatStore(
    (s) =>
      s.agentStates[agentId]?.sessionStates[sessionId ?? ""]?.messages ??
      NO_MESSAGES,
  );
  // The session's own name (ADR-106 D13) — the dispatch card's one line.
  const sessionTitle = useChatStore(
    (s) => s.agentStates[agentId]?.sessionStates[sessionId ?? ""]?.title ?? "",
  );
  // Fail-open: an unknown status (never fetched, node gone, row pruned) counts
  // as over, so a delegation whose run can no longer report itself still gets
  // its card instead of waiting forever. The cost is a brief "done" on a cold
  // read, before the first state lands.
  const over =
    getProcessingPhase(sessionStatus) === "idle" ||
    getProcessingPhase(sessionStatus) === "paused";
  // ponytail: the completion summary is the session's latest answer, not the
  // answer of this delegation's own round — two delegations to one session can
  // preview the same text. Upgrade path: read `fetchChatBlocks(ref)` per job
  // (we hold session id + round id) and use that round's `projection.answer`.
  const answer = latestAssistant(messages);
  const summary = receiptSummary(answer.body);
  const titleName = agent?.name?.trim() || "execute";
  const titleRole = agent?.role?.trim() || null;

  return (
    <div className="px-4 py-1" data-testid="chat-exec-events">
      {/* Header grammar shared with DelegationBubble: the bot's face and name. */}
      <div className="mb-1.5 flex items-center gap-2">
        <AgentAvatar
          agentId={agentId}
          displayName={agent?.name}
          avatarUrl={agent?.avatar}
          builtinAvatarId={agent?.builtin_avatar ?? null}
          version={agent?.version ?? undefined}
          size={AVATAR_CSS}
          className="shrink-0"
        />
        <div className="flex min-w-0 flex-col">
          <span className="truncate text-xs font-medium text-text-tertiary">
            {titleName}
          </span>
          {titleRole ? (
            <span className="truncate text-10 leading-tight text-text-tertiary">
              {titleRole}
            </span>
          ) : null}
        </div>
      </div>
      <div
        className="flex flex-col items-start gap-1"
        style={{ marginLeft: CHAT_INDENT_CSS }}
      >
        {group.events.map((ev) => {
          const card = eventCardView(ev, {
            over,
            sessionTitle,
            answerBody: summary,
            ...(answer.ts ? { answerTs: answer.ts } : {}),
          });
          if (!card) return null;
          const canOpen = !!sessionId;
          return (
            <button
              key={`${ev.callId}:${card.kind}`}
              type="button"
              disabled={!canOpen}
              data-testid="chat-exec-event"
              data-event={card.kind}
              onClick={() =>
                canOpen && onOpen(agentId, sessionId!, card.body || undefined)
              }
              className={cn(
                FIXED_RADIUS_CLASS,
                "block w-fit max-w-[var(--content-max-width)] overflow-hidden px-3 py-1.5 text-left transition-colors",
                bubbleShapeClass("peer"),
                "bg-chat-bubble hover:bg-[var(--color-accent)]/10",
                !canOpen && "cursor-default opacity-90",
              )}
              style={{ fontSize: BODY_FONT_SIZE }}
            >
              <span className="flex items-center gap-1.5">
                <span
                  className={cn(
                    "rounded-full px-1.5 py-0.5 text-10 font-semibold leading-tight",
                    TAG_CLASS[card.kind],
                  )}
                >
                  {t(TAG_I18N[card.kind])}
                </span>
                <span className="text-10 text-text-tertiary">
                  {formatClockTime(card.atMs)}
                </span>
              </span>
              {card.body ? (
                <span className="mt-1 block text-text-secondary">
                  {card.body}
                </span>
              ) : null}
            </button>
          );
        })}
      </div>
    </div>
  );
}

/** One host session whose log may carry delegations. */
export interface ChatExecuteHost {
  agentId: string;
  hostSessionId: string;
}

interface HostLog {
  agentId: string;
  messages: ChatMessage[];
}

/**
 * Every chat→execute delegation event these host logs prove.
 *
 * The host transcript lives under the chat subagent SessionManager — the
 * primary `/sessions/{sid}/messages` path 404s — so its rows are read over
 * HTTP. What is NOT polled is the knowledge that they changed: the runtime
 * republishes an unprojected (chat-host) child's `record_complete` onto the
 * parent MQTT plane, and the desktop writes each one into
 * `chatStore.agentStates[agent].sessionStates[host].messages`. That arrival is
 * the invalidation signal here — one re-read per burst, no timer.
 *
 * The re-read stays the source of truth for the CARD, not merely for the
 * signal: the anchor row — the host turn's inbound user entry, whose id is the
 * chat row's `message_id` — is never published as a record, so a live row on
 * its own cannot place a card on the transcript.
 */
export function useChatExecuteEvents(
  hosts: ChatExecuteHost[],
): ChatExecuteEvent[] {
  const [logs, setLogs] = useState<HostLog[]>(NO_HOSTS);
  // A joined key, not the array: callers build the list inline.
  const key = hosts
    .map((h) => `${h.agentId}:${h.hostSessionId}`)
    .filter((k) => k.split(":")[1])
    .join(",");
  // Parsed once — the same list feeds the live signal and the reads.
  const pairs = useMemo(
    () =>
      key
        ? key.split(",").map((k) => {
            const at = k.indexOf(":");
            return { agentId: k.slice(0, at), hostSessionId: k.slice(at + 1) };
          })
        : [],
    [key],
  );
  // Live row counts per host, as a STRING: zustand compares by value, and a
  // selector that builds a fresh array is a fresh snapshot on every check.
  // `messages` is optional at runtime — a sessionState can exist half-built.
  const pulse = useChatStore((s) =>
    pairs
      .map(
        (p) =>
          String(
            s.agentStates[p.agentId]?.sessionStates[p.hostSessionId]?.messages
              ?.length ?? 0,
          ),
      )
      .join(","),
  );
  // One in-flight state per host key, in a ref: the effect re-runs on every
  // live row, and a per-run flag would start one request per row instead of
  // coalescing them. Re-keying (a chat switch) replaces the object, which is
  // also how a read of the OLD host learns it must not write.
  const flight = useRef<{ key: string; busy: boolean; again: boolean }>({
    key: "",
    busy: false,
    again: false,
  });
  useEffect(() => {
    if (!key) {
      setLogs(NO_HOSTS);
      return;
    }
    if (flight.current.key !== key) flight.current = { key, busy: false, again: false };
    const st = flight.current;
    const load = async (): Promise<void> => {
      const pages = await Promise.all(
        pairs.map((p) => fetchSubagentMessages(p.agentId, "chat", p.hostSessionId)),
      );
      if (flight.current !== st) return;
      const next: HostLog[] = [];
      pages.forEach((page, i) => {
        const agentId = pairs[i]!.agentId;
        if (!page) return;
        const converted = (page.messages as ConversationEntry[])
          .map((e) => convertConversationEntry(e, agentId))
          .filter((m): m is ChatMessage => m !== null);
        next.push({ agentId, messages: converted });
      });
      setLogs(next.length > 0 ? next : NO_HOSTS);
    };
    const run = () => {
      if (st.busy) {
        st.again = true;
        return;
      }
      st.busy = true;
      void load().finally(() => {
        st.busy = false;
        if (st.again && flight.current === st) {
          st.again = false;
          run();
        }
      });
    };
    run();
  }, [key, pairs, pulse]);

  const events = useMemo(() => {
    const all: ChatExecuteEvent[] = [];
    for (const log of logs) all.push(...collectChatExecuteEvents(log.agentId, log.messages));
    return all.length > 0 ? all : NO_EVENTS;
  }, [logs]);
  return events;
}
