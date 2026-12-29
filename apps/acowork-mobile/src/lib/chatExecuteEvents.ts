/**
 * ADR-135 D25: a chat→execute delegation is drawn as transcript EVENTS, not as
 * a session's current state (mobile twin of Desktop's
 * `components/chat/ChatExecuteEvents.tsx` — the pure half).
 *
 * A card is one thing that happened, and it carries only its own facts:
 *
 *   dispatched  the host's `intent_send` call   (「已派发任务」)
 *   done/failed the receipt came back           (「已完成」/「未完成」+ 摘要)
 *
 * Placement is by ROW IDENTITY. The host log
 * (`…/subagents/chat/sessions/{sid}/messages`) and the chat transcript are two
 * different logs whose only common key is the id of the chat row that opened
 * the turn: the host turn's inbound entry id IS that row's `message_id`. An
 * event whose row is not in the loaded window has no place on the transcript
 * and is simply not drawn — never stacked at the tail.
 */

import { parseChatExecuteIntentResult, parseSubagentTargetFromCall } from './subagentCalls'
import type { TranscriptItem } from './chatTranscriptGroups'
import type { ChatMessage } from './types'

export type ChatExecuteEventKind = 'dispatched' | 'done' | 'failed'

export interface ChatExecuteEvent {
  /** The bot that ran the delegation (header face + name). */
  agentId: string
  /** The `intent_send` call id — one delegation, one id. Grouping + render key. */
  callId: string
  kind: ChatExecuteEventKind
  /** When it happened — the host log's own clock, epoch ms. Display only:
   *  nothing is placed by comparing it with a chat row's Unix seconds. */
  atMs?: number
  /** The execute session this delegation opened; absent → not clickable. */
  sessionId?: string
  /** The receipt's own words (a failed delegation's summary). */
  summary?: string
  /** `message_id` of the chat row that opened the turn — the anchor. */
  anchorRowId?: string
}

/** One delegation = the events it produced, drawn as one group. */
export interface ChatExecuteEventGroup {
  key: string
  agentId: string
  callId: string
  sessionId?: string
  events: ChatExecuteEvent[]
}

/** Stable empties — a fresh `[]` per render re-buckets forever. */
export const NO_EVENTS: ChatExecuteEvent[] = []
export const NO_GROUPS: ChatExecuteEventGroup[] = []

/** The tool fields the mobile `ChatMessage.payload` carries. */
interface ToolPayload {
  type?: string
  name?: string
  toolCallId?: string
}

function toolPayload(m: ChatMessage): ToolPayload | null {
  const p = m.payload as ToolPayload | undefined
  return p && typeof p.type === 'string' ? p : null
}

/**
 * Markdown → one line of prose: links keep their label, fences/markers go,
 * whitespace collapses — then cut. A card previews a receipt, never pastes it.
 */
export function receiptSummary(content: string, max = 140): string {
  const flat = (content ?? '')
    .replace(/```[a-zA-Z0-9_-]*\n?/g, '')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/`([^`]*)`/g, '$1')
    .replace(/^[ \t]*(?:[#>*-]+|\d+\.)[ \t]+/gm, '')
    .replace(/[*_~]+/g, '')
    .replace(/\s+/g, ' ')
    .trim()
  if (flat.length <= max) return flat
  return `${flat.slice(0, max - 1).trimEnd()}…`
}

/**
 * The events one chat host's log proves: each `intent_send` to the `execute`
 * destination gives a dispatch and its receipt. Specialist targets belong to
 * the execute surface, and a call with no result yet draws nothing.
 */
export function collectChatExecuteEvents(
  agentId: string,
  messages: ChatMessage[],
): ChatExecuteEvent[] {
  const results = new Map<string, ChatMessage>()
  for (const m of messages) {
    const p = toolPayload(m)
    if (p?.type === 'tool_result' && p.toolCallId) results.set(p.toolCallId, m)
  }
  const events: ChatExecuteEvent[] = []
  let anchorRowId: string | undefined
  for (const m of messages) {
    // The host's inbound entry id IS the chat row's `message_id` — the one key
    // both logs spell the same way.
    if (m.role === 'user') {
      anchorRowId = m.id || undefined
      continue
    }
    const p = toolPayload(m)
    if (p?.type !== 'tool_call' || p.name !== 'intent_send') continue
    if (parseSubagentTargetFromCall(m.content ?? '')) continue
    if (!p.toolCallId) continue
    const result = results.get(p.toolCallId)
    if (!result) continue
    // The mobile transcript carries no `toolStatus`, so the receipt's own shape
    // is the verdict: a parseable execute receipt is a dispatch, anything else
    // is the error text the call came back with.
    const parsed = parseChatExecuteIntentResult(result.content ?? '')
    const base = {
      agentId,
      callId: p.toolCallId,
      ...(anchorRowId ? { anchorRowId } : {}),
    }
    events.push({
      ...base,
      kind: 'dispatched',
      ...(m.created_at ? { atMs: m.created_at } : {}),
      ...(parsed ? { sessionId: parsed.sessionId } : {}),
    })
    events.push(
      parsed
        ? {
            ...base,
            kind: 'done',
            sessionId: parsed.sessionId,
            ...(result.created_at ? { atMs: result.created_at } : {}),
          }
        : {
            ...base,
            kind: 'failed',
            ...(result.created_at ? { atMs: result.created_at } : {}),
            summary: receiptSummary(result.content ?? ''),
          },
    )
  }
  return events
}

/** The row a transcript item draws — the only thing an anchor may match. */
function anchorRowOf(item: TranscriptItem) {
  return item.kind === 'run' ? item.anchorRow : item.row
}

/**
 * Bucket each delegation's events under the transcript item that carries its
 * turn's row. Identity only: an event whose row is not loaded (still above the
 * pagination window, or a host turn no chat row opened) is dropped.
 *
 * A session that already draws a run bubble (`execution_round` reference row)
 * keeps its own bubble, so its events are dropped here instead of drawn twice.
 */
export function groupEventsByRow(
  items: TranscriptItem[],
  events: ChatExecuteEvent[],
): Map<TranscriptItem, ChatExecuteEventGroup[]> {
  const out = new Map<TranscriptItem, ChatExecuteEventGroup[]>()
  if (items.length === 0 || events.length === 0) return out
  const covered = new Set<string>()
  const byRowId = new Map<string, TranscriptItem>()
  for (const item of items) {
    if (item.kind === 'run') covered.add(item.execSessionId)
    const id = anchorRowOf(item).meta?.message_id
    if (id) byRowId.set(id, item)
  }
  for (const ev of events) {
    if (!ev.anchorRowId) continue
    if (ev.sessionId && covered.has(ev.sessionId)) continue
    const item = byRowId.get(ev.anchorRowId)
    if (!item) continue
    const groups = out.get(item) ?? []
    const key = `${ev.agentId}:${ev.callId}`
    const group = groups.find((g) => g.key === key)
    if (group) {
      group.events.push(ev)
      if (ev.sessionId) group.sessionId = ev.sessionId
    } else {
      groups.push({
        key,
        agentId: ev.agentId,
        callId: ev.callId,
        ...(ev.sessionId ? { sessionId: ev.sessionId } : {}),
        events: [ev],
      })
    }
    out.set(item, groups)
  }
  return out
}
