/**
 * The chat surface's first frame — what the store paints from the device's
 * cache, and what it does when the revalidating read disagrees.
 *
 * The rule being pinned: the cache outranks nothing the service says. It is
 * painted before the read (that is its whole value), it is REPLACED by the
 * read, and when the read says the session no longer exists the cached copy is
 * dropped rather than left on screen — a dead transcript the human cannot
 * escape by leaving and coming back is worse than a spinner.
 *
 * `lib/api` is the seam, same as `agent-chat-session.test.ts`.
 */
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest'

const api = vi.hoisted(() => ({
  fetchDefaultChatSession: vi.fn(
    async (_agentId: string): Promise<import('../lib/types').ChatSessionInfo> => ({
      session_id: 'cs-9',
      kind: 'user_agent',
      title: 'Agent',
      created_at: 1,
      last_active_at: 1,
      message_count: 0,
    }),
  ),
  fetchChatMessages: vi.fn(
    async (
      _sid: string,
      _offset: number,
      _limit?: number,
    ): Promise<import('../lib/types').ChatMessagesPage> => ({
      messages: [],
      total: 0,
      offset: 0,
      limit: 20,
    }),
  ),
  sendChatMessage: vi.fn(),
  fanoutMentions: vi.fn(),
}))

vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>()
  return { ...actual, ...api }
})

import { GatewayError } from '../lib/api'
import { useChatSessionStore } from '../stores/chatSessionStore'
import { useAuthStore } from '../stores/authStore'
import {
  clearSessionWindowCache,
  getCachedPairSession,
  getCachedWindow,
  putCachedPairSession,
  putCachedWindow,
} from '../lib/sessionWindowCache'
import type { ChatMessageRow } from '../lib/types'

const OWNER = 'u1'
const AGENT = 'agent-1'
const SESSION = 'cs-1'

const row = (seq: number, body = `m${seq}`): ChatMessageRow => ({
  seq,
  ts: seq,
  from: 'u1',
  to: AGENT,
  kind: 'user_message',
  body,
})

const page = (messages: ChatMessageRow[], total = messages.length) => ({
  messages,
  total,
  offset: 0,
  limit: 20,
})

/** A read that never answers — the frame painted before it lands is the one
 *  under test. */
const pending = <T,>() => new Promise<T>(() => {})

/** Let the microtasks an `await` chain queued up settle. */
const tick = () => new Promise((r) => setTimeout(r, 0))

beforeEach(() => {
  window.localStorage.clear()
  clearSessionWindowCache(OWNER)
  useChatSessionStore.setState({ byAgent: {}, windows: {}, sending: {}, inflight: {} })
  useAuthStore.setState({ me: { user_id: OWNER } as never })
  api.fetchDefaultChatSession.mockClear()
  api.fetchChatMessages.mockClear()
})

afterEach(() => {
  clearSessionWindowCache(OWNER)
})

describe('chat first-frame cache', () => {
  it('openAgent paints the cached transcript before any round trip', async () => {
    putCachedPairSession(OWNER, AGENT, SESSION)
    putCachedWindow(OWNER, SESSION, { messages: [row(1)], total: 1 })
    api.fetchChatMessages.mockReturnValueOnce(pending())

    void useChatSessionStore.getState().openAgent(AGENT)
    await tick()

    const s = useChatSessionStore.getState()
    expect(s.byAgent[AGENT]).toEqual({ sessionId: SESSION, resolved: true })
    expect(s.windows[SESSION]?.tail).toEqual([row(1)])
    expect(s.windows[SESSION]?.fromCache).toBe(true)
    // The pair's session id came from the cache too — resolving it is itself a
    // round trip, and without it there would be no window to paint.
    expect(api.fetchDefaultChatSession).not.toHaveBeenCalled()
  })

  it('a revalidation that lands replaces the cached rows and is what the next cold start paints', async () => {
    putCachedPairSession(OWNER, AGENT, SESSION)
    putCachedWindow(OWNER, SESSION, { messages: [row(1)], total: 1 })
    api.fetchChatMessages.mockResolvedValueOnce(page([row(1), row(2)], 2))

    await useChatSessionStore.getState().openAgent(AGENT)

    const s = useChatSessionStore.getState()
    expect(s.windows[SESSION]?.tail).toEqual([row(1), row(2)])
    expect(s.windows[SESSION]?.fromCache).toBe(false)
    expect(s.windows[SESSION]?.total).toBe(2)
    expect(getCachedWindow(OWNER, SESSION)?.messages).toEqual([row(1), row(2)])
  })

  it('an offline revalidation keeps the cached rows on screen', async () => {
    putCachedPairSession(OWNER, AGENT, SESSION)
    putCachedWindow(OWNER, SESSION, { messages: [row(1)], total: 1 })
    api.fetchChatMessages.mockRejectedValueOnce(new Error('offline'))

    await useChatSessionStore.getState().openAgent(AGENT)

    const s = useChatSessionStore.getState()
    expect(s.windows[SESSION]?.tail).toEqual([row(1)])
    expect(s.byAgent[AGENT]).toEqual({ sessionId: SESSION, resolved: true })
    // Offline is when the cache earns its keep — nothing is thrown away for it.
    expect(api.fetchDefaultChatSession).not.toHaveBeenCalled()
    expect(getCachedPairSession(OWNER, AGENT)).toBe(SESSION)
  })

  it('a session the service no longer has drops the cached pair and resolves again', async () => {
    putCachedPairSession(OWNER, AGENT, SESSION)
    putCachedWindow(OWNER, SESSION, { messages: [row(1)], total: 1 })
    api.fetchChatMessages
      .mockRejectedValueOnce(new GatewayError(404, 'no such session'))
      .mockResolvedValueOnce(page([row(7)], 1))

    await useChatSessionStore.getState().openAgent(AGENT)

    const s = useChatSessionStore.getState()
    expect(api.fetchDefaultChatSession).toHaveBeenCalledWith(AGENT)
    expect(s.byAgent[AGENT]).toEqual({ sessionId: 'cs-9', resolved: true })
    expect(s.windows[SESSION]).toBeUndefined()
    expect(getCachedPairSession(OWNER, AGENT)).toBe('cs-9')
    expect(getCachedWindow(OWNER, SESSION)).toBeNull()
    expect(s.windows['cs-9']?.tail).toEqual([row(7)])
  })

  it('a re-read of a 404 costs nothing — a window the service answered is kept', async () => {
    api.fetchChatMessages.mockResolvedValueOnce(page([row(1)], 1))
    await useChatSessionStore.getState().openAgent(AGENT)
    api.fetchChatMessages.mockRejectedValueOnce(new GatewayError(404, 'gone'))

    const outcome = await useChatSessionStore.getState().refresh('cs-9')

    expect(outcome).toBe('error')
    expect(useChatSessionStore.getState().windows['cs-9']?.tail).toEqual([row(1)])
  })

  it('openGroup paints its cached page before the read, and never over a live window', async () => {
    putCachedWindow(OWNER, 'g-1', { messages: [row(1)], total: 1 })
    api.fetchChatMessages.mockReturnValueOnce(pending())

    void useChatSessionStore.getState().openGroup('g-1')
    await tick()
    expect(useChatSessionStore.getState().windows['g-1']?.tail).toEqual([row(1)])
    expect(useChatSessionStore.getState().windows['g-1']?.fromCache).toBe(true)

    // A window this process already read outranks the cache: repainting would
    // flash older rows every time the surface is re-entered.
    useChatSessionStore.setState({
      windows: {
        'g-2': {
          older: [],
          tail: [row(5)],
          tailLoaded: 1,
          total: 1,
          loadingOlder: false,
          loaded: true,
          fromCache: false,
        },
      },
    })
    putCachedWindow(OWNER, 'g-2', { messages: [row(1)], total: 1 })
    api.fetchChatMessages.mockReturnValueOnce(pending())

    void useChatSessionStore.getState().openGroup('g-2')
    await tick()
    expect(useChatSessionStore.getState().windows['g-2']?.tail).toEqual([row(5)])
  })

  it('caches nothing while nobody is signed in', async () => {
    useAuthStore.setState({ me: null as never })
    api.fetchChatMessages.mockResolvedValueOnce(page([row(1)], 1))

    await useChatSessionStore.getState().refresh(SESSION)

    expect(useChatSessionStore.getState().windows[SESSION]?.tail).toEqual([row(1)])
    expect(getCachedWindow(OWNER, SESSION)).toBeNull()
  })
})
