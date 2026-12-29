/**
 * ADR-135 §9 mobile migration (M1–M3). What the cases pin:
 *
 *   M1  a chat host session is resolved ONCE per (agent, chat); an unanswered
 *       resolve is not cached; the host's `session_state` is what settles the
 *       turn — idle vetoes the send claim, running speaks even with no claim,
 *       and no fact leaves the old claim-only behaviour untouched;
 *   M2  a chat→execute delegation is EVENTS anchored to the row that opened the
 *       turn: one delegation is one bubble, its receipt lands on that same
 *       bubble, an event whose row is outside the window is dropped, and an
 *       event a run bubble already narrates is not drawn twice;
 *   M3  an `intent_send` to a specialist leaves the explore fold as its own
 *       worker bubble (call + receipt paired, receipt not drawn twice), the
 *       store records a child session idempotently, and the bubble carries the
 *       callee + state word and nothing else (D25 reverse discipline).
 */
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  _resetChatHostSessionsForTests,
  peekChatHostSessionId,
  rememberChatHostSessionId,
  resolveChatHostSessionId,
} from '../lib/chatHostSession'
import { hostTurnState } from '../lib/useChatHostSessionId'
import {
  collectChatExecuteEvents,
  groupEventsByRow,
  receiptSummary,
  type ChatExecuteEvent,
} from '../lib/chatExecuteEvents'
import {
  parseChatExecuteIntentResult,
  parseInProcessSubagentResult,
  parseSubagentTargetFromCall,
} from '../lib/subagentCalls'
import { WorkerBubble, workerStateWord } from '../components/WorkerBubble'
import { useSubagentCapsuleStore } from '../stores/subagentCapsuleStore'
import { foldToolCalls } from '../screens/chat/ChatDetailScreen'
import type { TranscriptItem } from '../lib/chatTranscriptGroups'
import type { ChatMessage, ChatMessageRow } from '../lib/types'

const api = vi.hoisted(() => ({ resolveChatHostSession: vi.fn() }))

vi.mock('../lib/api', async (importOriginal) => {
  const orig = await importOriginal<typeof import('../lib/api')>()
  return { ...orig, resolveChatHostSession: api.resolveChatHostSession }
})

function msg(over: Partial<ChatMessage> & { id: string }): ChatMessage {
  return { role: 'assistant', content: '', created_at: 1, ...over }
}

function row(seq: number, messageId: string, kind = 'agent_message'): ChatMessageRow {
  return { seq, ts: seq, from: 'ag', to: 'u1', kind, body: '', meta: { message_id: messageId } }
}

const RECEIPT = JSON.stringify({
  delivery: 'in-process/async',
  session_id: 'exec-1',
  round_id: 'r1',
})

/** One host log: the human's row, the dispatch, the receipt. */
function hostLog(over: { receipt?: string; anchor?: string } = {}): ChatMessage[] {
  return [
    msg({ id: over.anchor ?? 'chat-row-7', role: 'user', content: '查一下 CI' }),
    msg({
      id: 'c1',
      content: JSON.stringify({ target: 'execute', intent: '查一下 CI' }),
      created_at: 2,
      payload: { type: 'tool_call', name: 'intent_send', toolCallId: 'call-1' },
    }),
    msg({
      id: 'r1',
      content: over.receipt ?? RECEIPT,
      created_at: 3,
      payload: { type: 'tool_result', name: 'intent_send', toolCallId: 'call-1' },
    }),
  ]
}

beforeEach(() => {
  _resetChatHostSessionsForTests()
  api.resolveChatHostSession.mockReset()
  useSubagentCapsuleStore.setState({ byParent: {}, view: null })
})

describe('M1 — chat host session coordinates', () => {
  it('resolves one (agent, chat) pair once, and remembers it', async () => {
    api.resolveChatHostSession.mockResolvedValue('host-1')
    expect(await resolveChatHostSessionId('ag', 'chat-1')).toBe('host-1')
    expect(await resolveChatHostSessionId('ag', 'chat-1')).toBe('host-1')
    expect(api.resolveChatHostSession).toHaveBeenCalledTimes(1)
    expect(peekChatHostSessionId('ag', 'chat-1')).toBe('host-1')
  })

  it('shares the one in-flight request between two mounts', async () => {
    api.resolveChatHostSession.mockResolvedValue('host-1')
    const [a, b] = await Promise.all([
      resolveChatHostSessionId('ag', 'chat-1'),
      resolveChatHostSessionId('ag', 'chat-1'),
    ])
    expect([a, b]).toEqual(['host-1', 'host-1'])
    expect(api.resolveChatHostSession).toHaveBeenCalledTimes(1)
  })

  it('does NOT cache a null answer — a host opened later must still be found', async () => {
    api.resolveChatHostSession.mockResolvedValueOnce(null).mockResolvedValueOnce('host-9')
    expect(await resolveChatHostSessionId('ag', 'chat-1')).toBeNull()
    expect(await resolveChatHostSessionId('ag', 'chat-1')).toBe('host-9')
    expect(api.resolveChatHostSession).toHaveBeenCalledTimes(2)
  })

  it('takes a host id learned elsewhere without a request', async () => {
    rememberChatHostSessionId('ag', 'chat-1', 'host-2')
    expect(await resolveChatHostSessionId('ag', 'chat-1')).toBe('host-2')
    expect(api.resolveChatHostSession).not.toHaveBeenCalled()
  })

  it('an idle host vetoes the send claim — no "working" line, no running turn', () => {
    expect(hostTurnState(true, { status: 'idle' }, false)).toEqual({
      turnLive: false,
      running: false,
      working: false,
    })
  })

  it('a running host says working even when this device sent nothing', () => {
    const live = hostTurnState(false, { status: 'tool_executing' }, false)
    expect(live.working).toBe(true)
    expect(hostTurnState(true, { status: 'thinking' }, false).turnLive).toBe(true)
  })

  it('no host fact keeps the claim-only behaviour exactly as before', () => {
    expect(hostTurnState(true, undefined, false)).toEqual({
      turnLive: true,
      running: true,
      working: true,
    })
    expect(hostTurnState(false, undefined, false)).toEqual({
      turnLive: false,
      running: false,
      working: false,
    })
    expect(hostTurnState(false, undefined, true).working).toBe(true)
  })

  it('the POST this device has in flight is working but NOT running — the Stop circle never covers it', () => {
    const inFlight = hostTurnState(false, undefined, true)
    expect(inFlight.working).toBe(true)
    expect(inFlight.running).toBe(false)
  })
})

describe('M2 — chat → execute delegation events', () => {
  it('a dispatch plus its receipt is two events on ONE call, anchored to the human row', () => {
    const events = collectChatExecuteEvents('ag', hostLog())
    expect(events.map((e) => e.kind)).toEqual(['dispatched', 'done'])
    expect(events.every((e) => e.callId === 'call-1')).toBe(true)
    expect(events.every((e) => e.anchorRowId === 'chat-row-7')).toBe(true)
    expect(events.every((e) => e.sessionId === 'exec-1')).toBe(true)
  })

  it('a receipt that is not an execute receipt is a failed delegation, with its own words', () => {
    const events = collectChatExecuteEvents('ag', hostLog({ receipt: 'gateway error: 503' }))
    expect(events.map((e) => e.kind)).toEqual(['dispatched', 'failed'])
    expect(events[1]!.summary).toBe('gateway error: 503')
    expect(events[0]!.sessionId).toBeUndefined()
  })

  it('a specialist target and an unanswered call draw nothing here', () => {
    const specialist = hostLog()
    specialist[1] = { ...specialist[1]!, content: JSON.stringify({ target: 'subagent:writer' }) }
    expect(collectChatExecuteEvents('ag', specialist)).toEqual([])
    const open = hostLog().slice(0, 2)
    expect(collectChatExecuteEvents('ag', open)).toEqual([])
  })

  it('one delegation is ONE bubble, and its receipt updates that same bubble', () => {
    const items: TranscriptItem[] = [{ kind: 'row', row: row(1, 'chat-row-7') }]
    const events = collectChatExecuteEvents('ag', hostLog())
    const groups = groupEventsByRow(items, events)
    expect(groups.get(items[0]!)).toHaveLength(1)
    expect(groups.get(items[0]!)?.[0]?.events.map((e) => e.kind)).toEqual(['dispatched', 'done'])
    expect(groups.get(items[0]!)?.[0]?.sessionId).toBe('exec-1')
  })

  it('the event stays on its own row — a later row never inherits it', () => {
    const items: TranscriptItem[] = [
      { kind: 'row', row: row(1, 'chat-row-7') },
      { kind: 'row', row: row(2, 'chat-row-8') },
    ]
    const groups = groupEventsByRow(items, collectChatExecuteEvents('ag', hostLog()))
    expect(groups.get(items[0]!)).toHaveLength(1)
    expect(groups.get(items[1]!)).toBeUndefined()
  })

  it('an event whose row is outside the loaded window is dropped, never stacked', () => {
    const items: TranscriptItem[] = [{ kind: 'row', row: row(1, 'chat-row-8') }]
    expect(groupEventsByRow(items, collectChatExecuteEvents('ag', hostLog())).size).toBe(0)
  })

  it('an event the run bubble already narrates is dropped, so one run is never drawn twice', () => {
    const anchor = row(1, 'chat-row-7')
    const run: TranscriptItem = {
      kind: 'run',
      instanceId: 'i1',
      execSessionId: 'exec-1',
      rounds: [],
      anchorRow: anchor,
    }
    expect(groupEventsByRow([run], collectChatExecuteEvents('ag', hostLog())).size).toBe(0)
  })

  it('receiptSummary flattens markdown to one cut line', () => {
    expect(receiptSummary('# 标题\n\n- **失败** [看这里](http://x)\n')).toBe('标题 失败 看这里')
    expect(receiptSummary('a'.repeat(200))).toHaveLength(140)
  })
})

describe('M3 — worker delegation on the execute surface', () => {
  it('reads the specialist name out of an intent_send call', () => {
    expect(parseSubagentTargetFromCall(JSON.stringify({ target: 'writer' }))).toBe('writer')
    expect(parseSubagentTargetFromCall(JSON.stringify({ target: 'subagent:writer' }))).toBe('writer')
    expect(parseSubagentTargetFromCall(JSON.stringify({ target: 'execute' }))).toBeNull()
    expect(
      parseSubagentTargetFromCall(
        JSON.stringify({ target: '11111111-2222-3333-4444-555555555555' }),
      ),
    ).toBeNull()
    expect(parseSubagentTargetFromCall('not json')).toBeNull()
  })

  it('reads the in-process receipt, body first and envelope footer last', () => {
    const current = parseInProcessSubagentResult(
      '做完了\n\n---\nSubagent \'writer\' (delivery: in-process, session_id: s-9) done',
    )
    expect(current).toMatchObject({ name: 'writer', sessionId: 's-9', reply: '做完了' })
    expect(parseInProcessSubagentResult('nothing to parse')).toBeNull()
  })

  it('an execute receipt is not an in-process subagent receipt', () => {
    expect(parseChatExecuteIntentResult(RECEIPT)).toMatchObject({ sessionId: 'exec-1' })
    expect(parseChatExecuteIntentResult('Subagent \'writer\' replied')).toBeNull()
  })

  it('a delegation leaves the explore fold as one bubble, its receipt not drawn twice', () => {
    const call = msg({
      id: 'c1',
      content: JSON.stringify({ target: 'writer', intent: '写一段' }),
      payload: { type: 'tool_call', name: 'intent_send', toolCallId: 'call-1' },
    })
    const receipt = msg({
      id: 'r1',
      content: "写完了\n\n---\nSubagent 'writer' (delivery: in-process, session_id: s-9) done",
      payload: { type: 'tool_result', name: 'intent_send', toolCallId: 'call-1' },
    })
    const thought = msg({ id: 't1', content: '想想', payload: { type: 'thought' } })
    const items = foldToolCalls([thought, call, receipt])
    expect(items.map((i) => i.type)).toEqual(['explore', 'worker'])
    const worker = items[1] as Extract<(typeof items)[number], { type: 'worker' }>
    expect(worker.name).toBe('writer')
    expect(worker.result?.id).toBe('r1')
    expect((items[0] as Extract<(typeof items)[number], { type: 'explore' }>).items).toEqual([
      thought,
    ])
  })

  it('the store records a child session once — a re-read replaces, never appends', () => {
    const store = useSubagentCapsuleStore.getState()
    store.note('parent-1', { name: 'writer', sessionId: 's-9', summary: 'a' })
    store.note('parent-1', { name: 'writer', sessionId: 's-9', summary: 'a' })
    expect(useSubagentCapsuleStore.getState().byParent['parent-1']).toHaveLength(1)
    store.note('parent-1', { name: 'writer', sessionId: 's-9', summary: 'b' })
    expect(useSubagentCapsuleStore.getState().byParent['parent-1']).toEqual([
      { name: 'writer', sessionId: 's-9', summary: 'b' },
    ])
    store.clearParent('parent-1')
    expect(useSubagentCapsuleStore.getState().byParent['parent-1']).toBeUndefined()
  })

  it('the state word prefers the published fact and falls back to the receipt', () => {
    expect(workerStateWord({ status: 'idle' }, false)).toBe('已完成')
    expect(workerStateWord({ status: 'tool_executing' }, true)).toBe('执行中')
    expect(workerStateWord(undefined, true)).toBe('已完成')
    expect(workerStateWord(undefined, false)).toBe('执行中')
  })

  it('the bubble carries the callee and the state word, and no control of its own', () => {
    const html = renderToStaticMarkup(
      <WorkerBubble name="writer" reply="写完了" hasResult onOpen={() => {}} />,
    )
    expect(html).toContain('data-testid="worker-bubble"')
    expect(html).toContain('delegation-callee">writer<')
    expect(html).toContain('已完成')
    expect(html).not.toContain('继续') // no "continue here" box (D25)
  })

  it('an event group is keyed by agent + call, so two delegations never merge', () => {
    const items: TranscriptItem[] = [{ kind: 'row', row: row(1, 'chat-row-7') }]
    const events: ChatExecuteEvent[] = [
      ...collectChatExecuteEvents('ag', hostLog()),
      { agentId: 'ag', callId: 'call-2', kind: 'dispatched', anchorRowId: 'chat-row-7' },
    ]
    expect(groupEventsByRow(items, events).get(items[0]!)).toHaveLength(2)
  })
})
