/**
 * An inbox row is one row: its title and timestamp arrive WITH it.
 *
 * The list used to draw a bot's title by asking that bot's Runtime for its
 * newest session — one request per bot, per entry. Now the directory read
 * carries the snapshot (`?with_inbox=1`, folded by the Gateway from a cache it
 * already holds) and a retained `.../inbox` push patches the one row that
 * changed. These cases pin the two halves the screen depends on: the row
 * renders from the snapshot, and a push patches it in place.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { ChatListScreen } from '../screens/chat/ChatListScreen'
import { useAgentStore } from '../stores/agentStore'
import { useAuthStore } from '../stores/authStore'
import { useNavStore } from '../stores/navStore'
import { clearAvatarCache } from '../lib/avatarCache'
import type { AgentSummary } from '../lib/types'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

/** Render counter. `agentIsWorking` is called exactly once per render of a
 *  mounted row, so it is the honest measure of "how many rows did this push
 *  redraw?" — and the assertion has to go through the real rule, so the mock
 *  calls the actual implementation. */
const renders = vi.hoisted(() => ({ working: 0 }))
vi.mock('../lib/sessionAttention', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/sessionAttention')>()
  return {
    ...actual,
    agentIsWorking: (s: Parameters<typeof actual.agentIsWorking>[0]) => {
      renders.working++
      return actual.agentIsWorking(s)
    },
  }
})

let host: HTMLDivElement
let root: Root

function seed(agents: AgentSummary[]): void {
  useAuthStore.setState({
    phase: 'ready',
    baseUrl: 'http://gw.test:19876',
    accessToken: 'tok',
    refreshToken: 'rt',
  })
  useNavStore.getState().popToRoot()
  useAgentStore.setState({
    nodes: [{ node_id: 'n-1', online: true, node_name: 'Dev' }],
    agentList: agents,
    agents: {},
    sessionStatuses: {},
    directoryLoading: false,
    startingAgentIds: new Set<string>(),
  })
}

const ROW: AgentSummary = {
  id: 'a-1',
  name: 'Senior',
  node_id: 'n-1',
  status: 'idle',
  recent: { session_id: 's-1', title: '季度复盘', updated_at: Date.now() },
}

/** The agent section renders first, so the first hint is the bot row's — the
 *  contacts section always contributes its own empty-state row. */
const rowHint = (): string =>
  host.querySelector('.list-row-hint')?.textContent ?? '<no row>'

beforeEach(() => {
  clearAvatarCache()
  vi.stubGlobal('fetch', vi.fn(async () => ({ ok: true, status: 200, json: async () => ({}), text: async () => '{}' })))
})

afterEach(() => {
  act(() => {
    root.unmount()
  })
  host.remove()
  vi.unstubAllGlobals()
})

async function mount(): Promise<void> {
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
  await act(async () => {
    root.render(<ChatListScreen />)
  })
  const group = host.querySelector<HTMLElement>('.list-section-toggle')
  if (!group) throw new Error('no node group rendered')
  await act(async () => {
    group.click()
  })
}

describe('inbox row from the directory snapshot', () => {
  it('renders the title from `recent` without asking any agent for its sessions', async () => {
    seed([ROW])
    await mount()
    expect(rowHint()).toBe('季度复盘')
    const fetchMock = fetch as unknown as ReturnType<typeof vi.fn>
    expect(fetchMock.mock.calls.some(([url]) => String(url).includes('/sessions'))).toBe(false)
  })

  it('shows the empty-session wording when the snapshot has no title', async () => {
    seed([{ ...ROW, recent: { session_id: 's-1', title: '', updated_at: 0 } }])
    await mount()
    expect(rowHint()).toBe('暂无会话')
  })

  it('patches the row in place when the inbox push lands', async () => {
    seed([ROW])
    await mount()
    await act(async () => {
      useAgentStore.getState().applyBotInbox('a-1', {
        session_id: 's-2',
        title: '新会话标题',
        updated_at: Date.now(),
      })
    })
    expect(rowHint()).toBe('新会话标题')
  })

  it('redraws ONE row per push, not the whole mounted list', async () => {
    seed([ROW, { ...ROW, id: 'a-2', name: 'Writer', recent: { ...ROW.recent!, session_id: 's-9' } }])
    await mount()
    const mounted = renders.working
    expect(mounted).toBeGreaterThan(0)

    // A push for one agent: its row must redraw, the row beside it must not.
    renders.working = 0
    await act(async () => {
      useAgentStore.getState().applyBotInbox('a-1', {
        session_id: 's-3',
        title: '刷新了',
        updated_at: Date.now(),
      })
    })
    expect(renders.working).toBe(1)
  })
})

describe('applyBotInbox', () => {
  it('keeps the list identity when the snapshot says nothing new', () => {
    seed([ROW])
    const before = useAgentStore.getState().agentList
    // The topic is retained: a reconnect replays what the list already shows.
    useAgentStore.getState().applyBotInbox('a-1', { ...ROW.recent! })
    expect(useAgentStore.getState().agentList).toBe(before)
  })

  it('ignores an agent the directory has not listed', () => {
    seed([ROW])
    const before = useAgentStore.getState()
    useAgentStore.getState().applyBotInbox('a-unknown', {
      session_id: 's-1',
      title: 'T',
      updated_at: 1,
    })
    expect(useAgentStore.getState()).toBe(before)
  })
})
