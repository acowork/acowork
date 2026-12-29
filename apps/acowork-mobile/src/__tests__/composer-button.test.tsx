/**
 * The composer's trailing circle, aligned with Desktop's chat composer.
 *
 * One control, two meanings (`composerButtonState`, Desktop's own rule): while
 * a turn runs the circle still SENDS when the composer holds a draft — the
 * message goes out with `interrupt` and aborts the run it lands on — and only
 * a running turn with an EMPTY composer means Stop. Stop is never disabled
 * (it is the only way out of a turn) and send never is either (an empty click
 * is a silent no-op — what used to keep the circle grey).
 *
 * What the cases pin:
 *
 *   1. the pure decision — mode, disabled, label, and which action it runs;
 *   2. the wiring — stopping hits `POST /sessions/{sid}/stop` and hands the
 *      send claim back at once, and a send during a live turn carries
 *      `interrupt: true` to the wire;
 *   3. the row itself — all four chat surfaces render the ONE `Composer`, and
 *      the 1:1 chat now has the `+` the group and user threads already had.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const api = vi.hoisted(() => ({
  fetchDefaultChatSession: vi.fn(async () => ({
    session_id: 'cs-1',
    kind: 'user_agent',
    title: 'Agent',
    created_at: 1,
    last_active_at: 1,
    message_count: 0,
  })),
  fetchChatMessages: vi.fn(async () => ({ messages: [], total: 0, offset: 0, limit: 50 })),
  sendChatMessage: vi.fn(
    async (
      _me: string,
      _sid: string,
      _text: string,
      _inReplyTo?: string,
      _attachmentIds?: string[],
      _address?: unknown,
      _attachedItems?: unknown[],
      _interrupt?: boolean,
    ) => ({ message_id: 'm-1', status: 'delivered' }),
  ),
  stopSession: vi.fn(async () => undefined),
  resolveChatHostSession: vi.fn(async (): Promise<string | null> => null),
  fetchChatBlocks: vi.fn(async () => []),
}))

vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>()
  return { ...actual, ...api }
})

import { composerButtonState } from '../lib/composerButton'
import { useChatSessionStore } from '../stores/chatSessionStore'
import { useAuthStore } from '../stores/authStore'
import { useChatStore } from '../stores/chatStore'
import { useAgentStore } from '../stores/agentStore'
import { AgentChatScreen } from '../screens/chat/AgentChatScreen'

const LABELS = { stop: '停止', send: '发送', sendNow: '发送并打断当前回答' }

function state(over: Partial<Parameters<typeof composerButtonState>[0]> = {}) {
  const actions = { send: vi.fn(), stop: vi.fn() }
  const out = composerButtonState(
    { live: false, hasDraft: false, blocked: false, ...over },
    actions,
    LABELS,
  )
  return { ...out, actions }
}

describe('composerButtonState — one circle, two meanings', () => {
  it('a live turn with an empty composer means Stop, and Stop is never disabled', () => {
    const s = state({ live: true, blocked: true })
    expect(s.mode).toBe('stop')
    expect(s.disabled).toBe(false)
    expect(s.label).toBe('停止')
    s.onPress()
    expect(s.actions.stop).toHaveBeenCalledTimes(1)
    expect(s.actions.send).not.toHaveBeenCalled()
  })

  it('a live turn WITH a draft still sends — and says it will interrupt', () => {
    const s = state({ live: true, hasDraft: true, blocked: true })
    expect(s.mode).toBe('send')
    expect(s.disabled).toBe(true) // a send is still gated by `blocked`…
    const clean = state({ live: true, hasDraft: true })
    expect(clean.mode).toBe('send')
    expect(clean.disabled).toBe(false)
    expect(clean.label).toBe('发送并打断当前回答')
    clean.onPress()
    expect(clean.actions.send).toHaveBeenCalledTimes(1)
  })

  it('an idle empty composer is a silent no-op send, not a disabled button', () => {
    const s = state()
    expect(s.mode).toBe('send')
    expect(s.disabled).toBe(false)
    expect(s.label).toBe('发送')
  })

  it('a read-only session can neither send nor stop', () => {
    expect(state({ readOnly: true }).disabled).toBe(true)
    expect(state({ readOnly: true, live: true }).disabled).toBe(true)
  })
})

describe('the Stop circle and the one-step send reach the wire', () => {
  beforeEach(() => {
    api.sendChatMessage.mockClear()
    api.stopSession.mockClear()
    useAuthStore.setState({ me: { user_id: 'u1', username: 'nancy', display_name: 'Nancy' } as never })
    useChatSessionStore.setState({ byAgent: {}, windows: {}, sending: {}, inflight: {} })
  })

  it('stopTurn interrupts the session and hands the claim back at once', async () => {
    useChatSessionStore.setState({
      inflight: { 'cs-1': { messageId: 'm-1', at: Date.now() } },
    })
    await useChatSessionStore.getState().stopTurn('agent-1', 'host-9', 'cs-1')
    expect(api.stopSession).toHaveBeenCalledWith('agent-1', 'host-9')
    // Optimistic, like Desktop's sendStop: the surface must stop claiming a
    // turn the human just stopped, without waiting for the Runtime's row.
    expect(useChatSessionStore.getState().inflight['cs-1']).toBeUndefined()
  })

  it('a send during a live turn carries interrupt: true', async () => {
    await useChatSessionStore.getState().openAgent('agent-1')
    await useChatSessionStore.getState().sendText('cs-1', '换一个思路', undefined, undefined, undefined, undefined, true)
    expect(api.sendChatMessage).toHaveBeenLastCalledWith(
      'u1',
      'cs-1',
      '换一个思路',
      undefined,
      undefined,
      undefined,
      undefined,
      true,
    )
  })

  it('a plain send declares nothing — the Runtime resolves the turn origin', async () => {
    await useChatSessionStore.getState().openAgent('agent-1')
    await useChatSessionStore.getState().sendText('cs-1', '在吗')
    expect(api.sendChatMessage.mock.calls.at(-1)?.[7]).toBeUndefined()
  })
})

describe('the 1:1 chat composer carries the `+` too', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => ({ ok: true, status: 200, json: async () => ({}), text: async () => '' })),
    )
    useAuthStore.setState({ me: { user_id: 'u1', username: 'nancy', display_name: 'Nancy' } as never })
    useChatStore.setState({ selectedAgentId: 'ag' })
    useAgentStore.setState({
      agents: { ag: { info: { id: 'ag', name: '小助手', node_id: 'n1' } as never, sessions: [] } },
    })
    useChatSessionStore.setState({
      byAgent: { ag: { sessionId: 'cs-1', agentId: 'ag' } } as never,
      windows: {
        'cs-1': { older: [], tail: [], tailLoaded: 0, total: 0, loadingOlder: false },
      } as never,
      sending: {},
      inflight: {},
    })
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(() => {
    act(() => root.unmount())
    container.remove()
    vi.unstubAllGlobals()
  })

  it('renders the shared row with the attachment picker, and no turn locks it', () => {
    act(() => root.render(<AgentChatScreen />))
    const row = container.querySelector('.composer')
    expect(row).toBeTruthy()
    // The `+` that only the group and user threads had, and the shared field.
    expect(row!.querySelector('[aria-label="添加"]')).toBeTruthy()
    const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!
    expect(field.disabled).toBe(false)
  })

  const sendLabel = () => container.querySelector('.composer-send')!.getAttribute('aria-label')

  it('no host to stop → the circle stays Send, never a dead Stop', async () => {
    // `resolveChatHostSession` answers null here (the fixture default): the
    // claim alone would light Stop, and stop() would return without a word.
    useChatSessionStore.setState({ inflight: { 'cs-1': { messageId: 'm-1', at: Date.now() } } })
    await act(async () => root.render(<AgentChatScreen />))
    expect(sendLabel()).toBe('发送')
  })

  it('the POST in flight is not a running turn — Stop only once the host runs', async () => {
    api.resolveChatHostSession.mockResolvedValueOnce('host-9')
    // Nothing published for host-9 yet: `hostBusy` is unknown, so only a real
    // claim may light Stop. The send POST sets `sending` — not a turn.
    await act(async () => root.render(<AgentChatScreen />))
    await act(async () => {
      useChatSessionStore.setState({ sending: { 'cs-1': true } })
    })
    expect(sendLabel()).toBe('发送')
    await act(async () => {
      useChatSessionStore.setState({ inflight: { 'cs-1': { messageId: 'm-1', at: Date.now() } } })
    })
    expect(sendLabel()).toBe('停止')
  })
})
