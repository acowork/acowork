/**
 * The inbox load runs once per entry, and reads the whole list in ONE request.
 *
 * Three things ask for the same load within milliseconds: the session
 * reaching `ready`, the inbox mounting, and a tab switch remounting it. Each
 * trigger used to run a directory read plus one session page per agent, so a
 * cold start fetched the entire inbox twice and every return to the chat tab
 * fetched it again. On a relay connection with 300 agents that is hundreds of
 * duplicated round trips.
 *
 * The row's title and timestamp now ride the directory read itself (the
 * Gateway folds each agent's newest session in for `with_inbox=1`), so the
 * per-agent page is gone entirely — these cases pin BOTH facts: one load per
 * entry, and zero per-agent session requests.
 *
 * The store keeps the module-level gates, so each case imports a fresh
 * instance rather than sharing a counter with the case before it.
 */
import { beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  fetchSessions: vi.fn(async () => ({ items: [], hasMore: false })),
  startAgent: vi.fn(async () => ({})),
}))

vi.mock('../lib/api', () => ({
  fetchSessions: mocks.fetchSessions,
  startAgent: mocks.startAgent,
}))

interface Store {
  useAgentStore: {
    getState(): {
      refreshInbox(options?: { force?: boolean }): Promise<boolean>
      setDirectorySource?: never
    }
    setState(patch: unknown): void
  }
  setDirectorySource(d: unknown): void
}

/** How many times the directory was read. The whole inbox load is this plus
 *  the node topology read — nothing per agent. */
const calls = { agents: 0, nodes: 0 }

async function freshStore(agents: number): Promise<Store> {
  vi.resetModules()
  mocks.fetchSessions.mockClear()
  calls.agents = 0
  calls.nodes = 0
  const mod = (await import('../stores/agentStore')) as unknown as Store
  mod.setDirectorySource({
    loadAgents: async () => {
      calls.agents++
      return Array.from({ length: agents }, (_, i) => ({
        id: `a-${i}`,
        name: `A${i}`,
        node_id: 'n-1',
        status: 'online',
      }))
    },
    loadUsers: async () => [],
    loadNodes: async () => {
      calls.nodes++
      return []
    },
  })
  return mod
}

describe('refreshInbox', () => {
  beforeEach(() => {
    vi.useRealTimers()
  })

  it('coalesces concurrent triggers into one load', async () => {
    const mod = await freshStore(6)
    const refresh = mod.useAgentStore.getState().refreshInbox

    await Promise.all([refresh(), refresh(), refresh()])

    // 6 agents, one directory read — not 18 session pages.
    expect(calls.agents).toBe(1)
    expect(calls.nodes).toBe(1)
    expect(mocks.fetchSessions).not.toHaveBeenCalled()
  })

  it('skips a re-entry inside the interval, and loads on demand', async () => {
    const mod = await freshStore(2)
    const refresh = mod.useAgentStore.getState().refreshInbox

    await refresh()
    expect(calls.agents).toBe(1)

    // Switching back to the chat tab: the list is 2 seconds old, and the
    // directory read is the whole inbox cost — re-reading it for nothing is
    // what this throttle exists to avoid.
    await refresh()
    expect(calls.agents).toBe(1)

    await refresh({ force: true })
    expect(calls.agents).toBe(2)
  })
})
