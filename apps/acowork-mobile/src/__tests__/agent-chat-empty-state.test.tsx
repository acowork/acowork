/**
 * The empty transcript state on the mobile agent chat.
 *
 * `resolved` says the pair's Chat session id is known — it does NOT say the
 * transcript has been read. Gating the empty state on `resolved` alone painted
 * "还没有消息，发一条开始对话" over conversations with hundreds of messages for
 * the whole first page round trip, which reads as data loss. The gate is the
 * window's own `loaded` flag: a page has to have landed before "nothing here"
 * is a fact.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { AgentChatScreen } from '../screens/chat/AgentChatScreen'
import { useAuthStore } from '../stores/authStore'
import { useAgentStore } from '../stores/agentStore'
import { useChatStore } from '../stores/chatStore'
import { useChatSessionStore } from '../stores/chatSessionStore'
import { useNavStore } from '../stores/navStore'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const AGENT = 'ag-1'
const SESSION = 'cs-1'

let container: HTMLDivElement
let root: Root

function mount(): void {
  act(() => root.render(<AgentChatScreen />))
}

const text = () => container.textContent ?? ''

beforeEach(() => {
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => ({ ok: true, status: 200, json: async () => ({}), text: async () => '' })),
  )
  useAuthStore.setState({ me: { user_id: 'u1', username: 'nancy', display_name: 'Nancy' } as never })
  useChatStore.setState({ selectedAgentId: AGENT })
  useAgentStore.setState({
    agents: { [AGENT]: { info: { id: AGENT, name: '小助手', node_id: 'n1' } as never, sessions: [] } },
  })
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
  useChatSessionStore.setState({ byAgent: {}, windows: {}, sending: {}, inflight: {} })
  vi.unstubAllGlobals()
})

describe('AgentChatScreen empty transcript', () => {
  it('reads as loading, not as empty, while the first page is in flight', () => {
    useChatSessionStore.setState({
      byAgent: { [AGENT]: { sessionId: SESSION, resolved: true } },
      windows: {},
      sending: {},
      inflight: {},
    })
    mount()

    expect(text()).toContain('载入中')
    expect(text()).not.toContain('还没有消息')
  })

  it('says the conversation is empty only once a page has landed', () => {
    useChatSessionStore.setState({
      byAgent: { [AGENT]: { sessionId: SESSION, resolved: true } },
      windows: {
        [SESSION]: {
          older: [],
          tail: [],
          tailLoaded: 0,
          total: 0,
          loadingOlder: false,
          loaded: true,
          fromCache: false,
        },
      },
      sending: {},
      inflight: {},
    })
    mount()

    expect(text()).toContain('还没有消息')
    expect(text()).not.toContain('载入中')
  })
})

/**
 * The history tap must not sit behind the network. Over the relay one round
 * trip costs seconds, so a warm session cache navigates the instant it is
 * tapped (the detail screen shows its own loading placeholder); only a cold
 * cache — nothing to open yet — waits for the list.
 */
describe('AgentChatScreen history tap', () => {
  const row = (session_id: string, updated_at: number) => ({
    session_id, title: session_id, created_at: 1, updated_at, can_write: true,
  })
  const jsonRes = (body: unknown) => ({
    ok: true,
    status: 200,
    json: async () => body,
    text: async () => JSON.stringify(body),
  })
  const historyButton = () => container.querySelector<HTMLButtonElement>('button.navbar-icon')!

  beforeEach(() => {
    useNavStore.setState({
      activeTab: 'chat',
      stacks: { chat: ['chat/list'], projects: ['projects/list'], docs: ['docs/list'], settings: ['settings/root'] },
    })
  })

  it('warm cache: opens the newest cached session and navigates without awaiting it', () => {
    vi.stubGlobal('fetch', vi.fn(async (url: string) =>
      url.includes('/sessions?')
        ? jsonRes({ sessions: [row('old', 1), row('newest', 9)], page: 1, total_pages: 1 })
        : jsonRes({}),
    ))
    useAgentStore.setState({
      agents: {
        [AGENT]: {
          info: { id: AGENT, name: '小助手', node_id: 'n1' } as never,
          sessions: [row('old', 1), row('newest', 9)] as never,
        },
      },
    })
    // The open never settles: if navigation waited on it, it would never happen.
    const openSession = vi.fn(() => new Promise<boolean>(() => {}))
    useChatStore.setState({ openSession: openSession as never })
    mount()

    act(() => historyButton().click())

    expect(openSession).toHaveBeenCalledWith(AGENT, 'newest')
    expect(useNavStore.getState().stacks.chat).toEqual(['chat/list', 'chat/detail'])
  })

  it('cold cache: list → open → navigate, in that order', async () => {
    let releaseList!: () => void
    const gate = new Promise<void>((r) => { releaseList = r })
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      if (!url.includes('/sessions?')) return jsonRes({})
      // Held open so the cache is genuinely cold when the tap lands.
      await gate
      return jsonRes({ sessions: [row('s9', 9)], page: 1, total_pages: 1 })
    }))
    const stackAtOpen: string[][] = []
    const openSession = vi.fn(async () => {
      stackAtOpen.push(useNavStore.getState().stacks.chat.slice())
      return true
    })
    useChatStore.setState({ openSession: openSession as never })
    mount()

    act(() => historyButton().click())
    // Nothing to show yet — navigating here would paint an empty transcript.
    expect(useNavStore.getState().stacks.chat).toEqual(['chat/list'])

    await act(async () => {
      releaseList()
      await gate
    })
    expect(openSession).toHaveBeenCalledWith(AGENT, 's9')
    expect(stackAtOpen[0]).toEqual(['chat/list']) // open requested BEFORE the push
    expect(useNavStore.getState().stacks.chat).toEqual(['chat/list', 'chat/detail'])
  })
})
