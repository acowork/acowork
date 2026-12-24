/**
 * The transcript first-frame cache (`lib/sessionWindowCache`) — the store the
 * chat surface paints from before any round trip.
 *
 * The rules pinned here are the ones the cache is allowed to get wrong only
 * at the cost of a bad first frame:
 *
 *   it is scoped to the signed-in account (a transcript is private);
 *   a corrupt, foreign or refused blob is a MISS, never a crash;
 *   the budgets bound what one session can leak on the device;
 *   writes are coalesced — a `wake()` storm must not re-stringify the blob
 *   once per doorbell on the same frame.
 */
import { describe, expect, it, beforeEach, afterEach, vi } from 'vitest'
import {
  clearSessionWindowCache,
  flushSessionWindowCache,
  getCachedWindow,
  putCachedPairSession,
  putCachedWindow,
} from '../lib/sessionWindowCache'
import type { ChatMessageRow } from '../lib/types'

const OWNER = 'u1'
const KEY = `acowork.session.cache.v1.${OWNER}`

const row = (seq: number): ChatMessageRow => ({
  seq,
  ts: seq,
  from: 'u1',
  to: 'agent-1',
  kind: 'user_message',
  body: `m${seq}`,
})

/** Re-read the persisted blob through a fresh module instance, the way a cold
 *  start does. */
async function coldStart() {
  vi.resetModules()
  return import('../lib/sessionWindowCache')
}

beforeEach(() => {
  window.localStorage.clear()
  clearSessionWindowCache(OWNER)
})

afterEach(() => {
  clearSessionWindowCache(OWNER)
  vi.useRealTimers()
})

describe('sessionWindowCache', () => {
  it('a window written for one account is invisible to another', () => {
    putCachedWindow(OWNER, 'cs-1', { messages: [row(1)], total: 1 })
    expect(getCachedWindow(OWNER, 'cs-1')?.messages).toHaveLength(1)
    expect(getCachedWindow('u2', 'cs-1')).toBeNull()
  })

  it('survives a cold start — that is the whole point of it', async () => {
    putCachedPairSession(OWNER, 'agent-1', 'cs-1')
    putCachedWindow(OWNER, 'cs-1', { messages: [row(1), row(2)], total: 7 })
    flushSessionWindowCache()

    const cold = await coldStart()
    expect(cold.getCachedPairSession(OWNER, 'agent-1')).toBe('cs-1')
    expect(cold.getCachedWindow(OWNER, 'cs-1')).toEqual({
      messages: [row(1), row(2)],
      total: 7,
    })
  })

  it('reads a corrupt blob as a miss, not a crash', async () => {
    window.localStorage.setItem(KEY, '{not json')
    const cold = await coldStart()
    expect(cold.getCachedWindow(OWNER, 'cs-1')).toBeNull()
    expect(cold.getCachedPairSession(OWNER, 'agent-1')).toBeNull()
  })

  it('drops a window whose rows lack the fields the transcript is keyed on', async () => {
    window.localStorage.setItem(
      KEY,
      JSON.stringify({
        pairs: { 'agent-1': { chatSessionId: 'cs-1', usedAt: 1 } },
        windows: {
          'cs-1': { messages: [{ seq: 1, kind: 'user_message' }], total: 1, usedAt: 1 },
          'cs-2': { messages: [row(1)], total: 1, usedAt: 1 },
        },
      }),
    )
    const cold = await coldStart()
    expect(cold.getCachedWindow(OWNER, 'cs-1')).toBeNull()
    expect(cold.getCachedWindow(OWNER, 'cs-2')?.messages).toEqual([row(1)])
    // The pair mapping is a few bytes and is what makes a first frame possible
    // at all — a bad window beside it is no reason to drop it.
    expect(cold.getCachedPairSession(OWNER, 'agent-1')).toBe('cs-1')
  })

  it('evicts the least recently used windows past the budget', async () => {
    vi.useFakeTimers()
    for (let i = 0; i < 20; i++) {
      putCachedWindow(OWNER, `cs-${i}`, { messages: [row(i)], total: 1 })
      vi.advanceTimersByTime(1) // one distinct `usedAt` per write
    }
    // Re-reading a session is what makes it recent — the read that the LRU
    // order is supposed to protect.
    getCachedWindow(OWNER, 'cs-0')
    flushSessionWindowCache()
    vi.useRealTimers()

    const cold = await coldStart()
    expect(cold.getCachedWindow(OWNER, 'cs-0')).not.toBeNull()
    expect(cold.getCachedWindow(OWNER, 'cs-19')).not.toBeNull()
    expect(cold.getCachedWindow(OWNER, 'cs-8')).toBeNull()
  })

  it('coalesces writes into one storage write per frame', () => {
    vi.useFakeTimers()
    const setItem = vi.spyOn(Storage.prototype, 'setItem')
    for (let i = 0; i < 5; i++) {
      putCachedWindow(OWNER, `cs-${i}`, { messages: [row(i)], total: 1 })
    }
    expect(setItem).not.toHaveBeenCalled()
    vi.advanceTimersByTime(300)
    expect(setItem).toHaveBeenCalledTimes(1)
    setItem.mockRestore()
  })
})
