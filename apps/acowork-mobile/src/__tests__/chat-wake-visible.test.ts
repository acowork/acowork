/**
 * The chat doorbell re-reads the transcript on screen, and only that one.
 *
 * `acowork/users/{me}/chat/changed` is content-free — the broker has no
 * subscription ACL, so it names no session and the listener decides. The old
 * rule was "every chat this process has opened", which made one doorbell ring
 * N window reads: N grew with uptime and with how many bots had been tapped,
 * not with what the user was looking at. On a relay connection that is exactly
 * the cost that must not scale with the fleet.
 */
import { beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  fetchChatMessages: vi.fn(async (_id: string, _offset: number, _limit?: number) => ({ messages: [], total: 0 })),
  fetchDefaultChatSession: vi.fn(async () => ({ session_id: 'cs-0' })),
  sendChatMessage: vi.fn(async () => ({ status: 'delivered', message_id: 'm-1' })),
  fanoutMentions: vi.fn(async () => ({})),
}))

// Only the three calls the store makes are replaced — the rest of `lib/api`
// keeps its real exports (authStore installs its bridge at module load).
vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>()
  return {
    ...actual,
    fetchChatMessages: mocks.fetchChatMessages,
    fetchDefaultChatSession: mocks.fetchDefaultChatSession,
    sendChatMessage: mocks.sendChatMessage,
    fanoutMentions: mocks.fanoutMentions,
  }
})

import { useChatSessionStore } from '../stores/chatSessionStore'
import { useChatStore } from '../stores/chatStore'
import { useProjectGroupStore } from '../stores/projectGroupStore'
import { useNavStore } from '../stores/navStore'

/** Three agents this process has opened, plus a group store. */
function seed(): void {
  useChatSessionStore.setState({
    byAgent: {
      'a-1': { sessionId: 'cs-1', resolved: true },
      'a-2': { sessionId: 'cs-2', resolved: true },
      'a-3': { sessionId: 'cs-3', resolved: true },
    },
    windows: {},
    sending: {},
    inflight: {},
  })
  useChatStore.setState({ selectedAgentId: null })
  useProjectGroupStore.setState({ activeGroupId: null })
}

const STACKS = (route: string) =>
  ({ chat: ['chat/list', route], settings: ['settings/root'], projects: ['projects/list'] }) as never

/** Navigate: `route` on the chat tab, or another tab altogether. */
function go(route: string, tab: 'chat' | 'settings' = 'chat'): void {
  useNavStore.setState({ activeTab: tab, stacks: STACKS(route) })
}

beforeEach(() => {
  mocks.fetchChatMessages.mockClear()
  seed()
  useNavStore.setState({ activeTab: 'chat', stacks: STACKS('chat/list') })
})

describe('chatSessionStore.wake', () => {
  it('drops the doorbell when no transcript is on screen', async () => {
    await useChatSessionStore.getState().wake()
    expect(mocks.fetchChatMessages).not.toHaveBeenCalled()
  })

  it('re-reads only the agent chat that is on screen', async () => {
    useChatStore.setState({ selectedAgentId: 'a-2' })
    go('chat/agent')

    await useChatSessionStore.getState().wake()

    expect(mocks.fetchChatMessages).toHaveBeenCalledTimes(1)
    expect(mocks.fetchChatMessages.mock.calls[0]?.[0]).toBe('cs-2')
  })

  it('re-reads only the group chat that is on screen', async () => {
    useProjectGroupStore.setState({ activeGroupId: 'g-9' })
    go('chat/group')

    await useChatSessionStore.getState().wake()

    expect(mocks.fetchChatMessages).toHaveBeenCalledTimes(1)
    expect(mocks.fetchChatMessages.mock.calls[0]?.[0]).toBe('g-9')
  })

  it('drops the doorbell on another tab even with a transcript still selected', async () => {
    useChatStore.setState({ selectedAgentId: 'a-2' })
    go('chat/agent', 'settings')

    await useChatSessionStore.getState().wake()

    expect(mocks.fetchChatMessages).not.toHaveBeenCalled()
  })
})
