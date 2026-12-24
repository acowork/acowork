/**
 * Inbox groups are collapsed until asked for.
 *
 * The inbox is unbounded — bots × nodes, plus groups and contacts — and every
 * agent row is a row, an avatar read and a subscriber. Grouping alone did not
 * bound any of it: the whole fleet mounted on entry. A closed group renders no
 * children at all (not hidden ones), so entering the inbox now costs the
 * headers and nothing else, and searching opens every group because a result
 * the user cannot see is not a result.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { ChatListScreen } from '../screens/chat/ChatListScreen'
import { useAgentStore } from '../stores/agentStore'
import { useAuthStore } from '../stores/authStore'
import { useNavStore } from '../stores/navStore'
import { clearAvatarCache } from '../lib/avatarCache'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
let fetchMock: ReturnType<typeof vi.fn>

function seed(): void {
  useAuthStore.setState({
    phase: 'ready',
    baseUrl: 'http://gw.test:19876',
    accessToken: 'tok',
    refreshToken: 'rt',
  })
  useNavStore.getState().popToRoot()
  useAgentStore.setState({
    nodes: [
      { node_id: 'n-1', online: true, node_name: 'Dev' },
      { node_id: 'n-2', online: true, node_name: 'Box' },
    ],
    agentList: [
      { id: 'a-1', name: 'Senior', node_id: 'n-1', status: 'idle', avatar: 'assets/a.png' },
      { id: 'a-2', name: 'Writer', node_id: 'n-2', status: 'idle', avatar: 'assets/b.png' },
    ],
    agents: {},
    sessionStatuses: {},
    directoryLoading: false,
    startingAgentIds: new Set<string>(),
  })
}

const toggles = (): HTMLElement[] =>
  [...host.querySelectorAll<HTMLElement>('.list-section-toggle')]
/** The `i`-th group header (fails loudly when it did not render). */
const toggle = (i: number): HTMLElement => {
  const el = toggles()[i]
  if (!el) throw new Error(`no group header #${i}`)
  return el
}
const rows = (): string[] =>
  [...host.querySelectorAll('.row-title')].map((el) => el.textContent ?? '')
const search = (value: string): void => {
  const input = host.querySelector<HTMLInputElement>('.searchbar-input')
  if (!input) throw new Error('no search input')
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  act(() => {
    setter?.call(input, value)
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

beforeEach(async () => {
  clearAvatarCache()
  fetchMock = vi.fn(async () => ({ ok: true, status: 200, json: async () => ({}), text: async () => '{}' }))
  vi.stubGlobal('fetch', fetchMock)
  seed()
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
  await act(async () => {
    root.render(<ChatListScreen />)
  })
})

afterEach(() => {
  act(() => {
    root.unmount()
  })
  host.remove()
  vi.unstubAllGlobals()
})

describe('inbox node groups', () => {
  it('renders headers only — no agent rows, no avatar reads', () => {
    expect(toggles()).toHaveLength(2)
    expect(toggles().every((t) => t.getAttribute('aria-expanded') === 'false')).toBe(true)
    expect(rows()).toEqual([])
    expect(fetchMock.mock.calls.some(([url]) => String(url).includes('avatar-file'))).toBe(false)
  })

  it('opens one group at a time', async () => {
    await act(async () => {
      toggle(0).click()
    })
    expect(toggle(0).getAttribute('aria-expanded')).toBe('true')
    expect(rows()).toHaveLength(1)
    expect(toggle(1).getAttribute('aria-expanded')).toBe('false')

    await act(async () => {
      toggle(0).click()
    })
    expect(rows()).toEqual([])
  })

  it('opens every group while searching', () => {
    search('Wri')
    expect(rows()).toEqual(['Writer'])
    search('')
    expect(rows()).toEqual([])
  })
})
