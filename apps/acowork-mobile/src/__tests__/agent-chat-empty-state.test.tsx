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
