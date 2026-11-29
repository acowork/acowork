/**
 * The lazy explore block (t-01412679) — the mobile twin of the Desktop pass.
 *
 * What this pins, in the order the savings could silently disappear:
 *
 *   1. a history row arrives as an `explore_stub` and the collapsed header is
 *      drawn from its METADATA (`steps`, tool names) — no rows, no detail read;
 *   2. the detail read happens on the first EXPAND, once (a double tap shares
 *      one in-flight request), and a failed read is retryable;
 *   3. a cached raw run whose rows the server now folds into a stub is dropped
 *      on merge, or the reader sees the run twice — reachable on the ordinary
 *      path, because the newest page leaves its trailing run raw.
 */
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { ExploreBlock } from '../components/ExploreBlock'
import { foldToolCalls } from '../screens/chat/ChatDetailScreen'
import {
  applyWindow,
  dropRowsCoveredByStubs,
  emptyView,
  setChatTransport,
  useChatStore,
  type ChatTransport,
} from '../stores/chatStore'
import type { ChatMessage, ExploreStubMeta, MessagesWindow } from '../lib/types'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const stubMeta: ExploreStubMeta = {
  start: 0,
  end: 6,
  rawCount: 6,
  steps: 4,
  tools: ['file_read', 'bash', 'bash'],
  toolsTruncated: false,
}

function stubRow(id = 'r0', meta = stubMeta): ChatMessage {
  return {
    id, role: 'assistant', content: '', created_at: 1, kind: 'text',
    payload: { type: 'explore_stub' }, exploreStub: meta,
  }
}

function rawRow(id: string, toolCallId: string, at = 2): ChatMessage {
  return { id, role: 'assistant', content: 'x', created_at: at, kind: 'text', payload: { type: 'tool_call', name: 'bash', toolCallId } }
}

function transportWith(detail: (a: string, s: string, start: number, end: number) => Promise<ChatMessage[]>): ChatTransport {
  return {
    openSession: vi.fn(async () => {}),
    fetchMessages: vi.fn(async (): Promise<MessagesWindow> => ({ messages: [], offset: 0, limit: 0, total: 0 })),
    fetchSessions: vi.fn(async () => ({ items: [], hasMore: false })),
    createSession: vi.fn(async () => ({ session_id: 'n', title: 'n' })),
    deleteSession: vi.fn(async () => {}),
    fetchSnapshot: vi.fn(async () => ({ status: null, messageCount: null })),
    send: vi.fn(async () => 'x'),
    approval: vi.fn(async () => {}),
    answer: vi.fn(async () => {}),
    fetchMessageDetail: vi.fn(detail),
  }
}

describe('the collapsed stub renders from metadata alone', () => {
  it('folds a stub row into its own block and keeps a trailing raw run separate', () => {
    const items = foldToolCalls([stubRow(), rawRow('r6', 't1')])
    expect(items).toHaveLength(2)
    expect(items[0]).toMatchObject({ type: 'explore', stubId: 'r0', items: [expect.objectContaining({ id: 'r0' })] })
    expect(items[1]).toMatchObject({ type: 'explore', items: [expect.objectContaining({ id: 'r6' })] })
    expect((items[1] as { stub?: ExploreStubMeta }).stub).toBeUndefined()
  })

  it('draws the header from the stub and asks for nothing until expanded', async () => {
    const onFetchDetail = vi.fn()
    const host = document.createElement('div')
    const root = createRoot(host)
    await act(async () => {
      root.render(<ExploreBlock items={[stubRow()]} stub={stubMeta} onFetchDetail={onFetchDetail} />)
    })
    await act(async () => { await Promise.resolve() })
    expect(host.textContent).toContain('4')            // steps, not rows
    expect(host.textContent).toContain('bash ×2')      // tools from metadata
    expect(onFetchDetail).not.toHaveBeenCalled()

    const toggle = host.querySelector('.explore-toggle') as HTMLButtonElement
    await act(async () => { toggle.click() })
    expect(onFetchDetail).toHaveBeenCalledTimes(1)
    // Still no rows: the fetch is in flight, the header already said enough.
    expect(host.textContent).toContain('加载中')
    await act(async () => root.unmount())
  })

  it('renders the fetched rows in place of the placeholder', async () => {
    const host = document.createElement('div')
    const root = createRoot(host)
    const details: ChatMessage[] = [
      rawRow('r0', 't1'),
      { ...rawRow('r1', 't1'), payload: { type: 'tool_result', name: 'bash', toolCallId: 't1' } },
    ]
    await act(async () => {
      root.render(<ExploreBlock items={[stubRow()]} stub={stubMeta} details={details} />)
    })
    const toggle = host.querySelector('.explore-toggle') as HTMLButtonElement
    await act(async () => { toggle.click() })
    expect(host.querySelectorAll('.explore-item')).toHaveLength(1) // call+result paired
    expect(host.textContent).not.toContain('加载中')
    await act(async () => root.unmount())
  })
})

describe('fetchExploreDetail', () => {
  beforeEach(() => {
    useChatStore.setState({ agentStates: {}, selectedAgentId: 'a1' })
  })

  it('reads a wide run in slices, caches the rows, and shares one in-flight request', async () => {
    const wide: ExploreStubMeta = { start: 0, end: 1200, rawCount: 1200, steps: 600, tools: [], toolsTruncated: true }
    const t = transportWith(async (_a, _s, start, end) => [rawRow(`r${start}`, 't1'), rawRow(`r${end - 1}`, 't2')])
    setChatTransport(t)
    useChatStore.setState({ agentStates: { a1: { ...emptyView(), activeSessionId: 's1' } } })

    const [a, b] = await Promise.all([
      useChatStore.getState().fetchExploreDetail('a1', 's1', 'r0', wide),
      useChatStore.getState().fetchExploreDetail('a1', 's1', 'r0', wide),
    ])
    // 1200 entries / 500-per-request ceiling = three slices, ONE request each
    // for the two concurrent expands.
    expect(t.fetchMessageDetail).toHaveBeenCalledTimes(3)
    expect(a).toHaveLength(6)
    expect(b).toBe(a)

    // Cached: a later expand of the same block costs nothing.
    await useChatStore.getState().fetchExploreDetail('a1', 's1', 'r0', wide)
    expect(t.fetchMessageDetail).toHaveBeenCalledTimes(3)
  })

  it('marks a failed read so the block can retry, and a retry re-issues it', async () => {
    let fail = true
    const t = transportWith(async () => {
      if (fail) throw new Error('boom')
      return [rawRow('r0', 't1')]
    })
    setChatTransport(t)
    useChatStore.setState({ agentStates: { a1: { ...emptyView(), activeSessionId: 's1' } } })

    await useChatStore.getState().fetchExploreDetail('a1', 's1', 'r0', stubMeta)
    expect(useChatStore.getState().agentStates.a1!.exploreDetails.r0).toEqual({ error: true })

    fail = false
    const rows = await useChatStore.getState().fetchExploreDetail('a1', 's1', 'r0', stubMeta)
    expect(rows).toHaveLength(1)
    expect(useChatStore.getState().agentStates.a1!.exploreDetails.r0?.rows).toHaveLength(1)
  })
})

describe('window merge', () => {
  it('drops a cached raw run the server now folds into a stub, and nothing else', () => {
    // Cache: an old bubble, then the run's raw rows (the trailing run of the
    // previous page), addressed by coordinate from offset 0.
    const cache = [
      { id: 'b0', role: 'user', content: 'hi', created_at: 1, kind: 'text' } as ChatMessage,
      rawRow('r1', 't1', 2),
      rawRow('r2', 't1', 3),
    ]
    // Server: the same bubble, and the run as ONE stub over coordinates [1, 3).
    const serverStub = stubRow('r1', { start: 1, end: 3, rawCount: 2, steps: 1, tools: ['bash'], toolsTruncated: false })
    const server = [cache[0]!, serverStub]

    // r1 survives because the server carries that id — its stub IS the run's
    // representation there, and dropping it would delete the block. r2 is the
    // leftover that has no server copy, so it goes.
    const kept = dropRowsCoveredByStubs(cache, 0, server)
    expect(kept.map((m) => m.id)).toEqual(['b0', 'r1'])
    expect(kept[1]!.exploreStub).toBeUndefined() // still the raw copy here
    const merged = applyWindow(
      { ...emptyView(), messages: cache, messageOffset: 0, messageLimit: 3, messageTotal: 3 },
      { messages: server, offset: 0, limit: 3, total: 3 },
    )
    expect(merged.messages.map((m) => m.id)).toEqual(['b0', 'r1'])
    expect(merged.messages[1]!.exploreStub).toBeDefined()
  })

  it('leaves the cache alone when the server has no stubs', () => {
    const cache = [rawRow('r1', 't1')]
    expect(dropRowsCoveredByStubs(cache, 0, [rawRow('r1', 't1')])).toBe(cache)
  })
})