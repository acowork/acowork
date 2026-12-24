/**
 * Session window cache — the rows this device last rendered for a Chat
 * session, plus the session the 1:1 surface resolved for each bot.
 *
 * Why: opening a bot's chat used to paint nothing until two round trips
 * landed — the pair's session id, then its newest page (which the Gateway
 * answers by resolving one block per execution round, the expensive part).
 * Both answers are stable, so the phone can paint what it last saw and let
 * the revalidating read replace it: the same "cache first, diff after" rule
 * the avatar cache follows.
 *
 * The pair mapping is cached as well as the rows: `openAgent` cannot address
 * a window it has no session id for, so a rows-only cache would still owe the
 * `default?pair=` round trip before the first paint.
 *
 * Persistence is `localStorage` — the WebView's only synchronous store, and a
 * first frame that awaits IndexedDB is not a first frame. The blob is scoped
 * by account (`me`): a transcript is private, and this app keeps no other
 * per-account guard on the device.
 *
 * Nothing here is a correctness requirement. Every entry is derived data: a
 * miss, a corrupt blob, a refused write all degrade to "read it from the
 * service", which is what the app did before this cache existed.
 */

import type { ChatMessageRow } from './types'

/** Storage key prefix; the account id is appended. Versioned — a shape change
 *  must not be read as the old one. */
const KEY_PREFIX = 'acowork.session.cache.v1'

/** Sessions kept before the least-recently-used ones go. */
const MAX_SESSIONS = 12

/** Budget for the persisted JSON, in characters. */
const MAX_CHARS = 600_000

/** Coalescing window for the storage write, in ms — a `wake()` storm must not
 *  re-stringify the blob once per doorbell on one frame. */
const FLUSH_DELAY_MS = 250

/** The newest page this device rendered for one Chat session. */
export interface CachedWindow {
  messages: ChatMessageRow[]
  /** The session's message count when the page landed — `loadOlder`'s end. */
  total: number
}

interface StoredWindow extends CachedWindow {
  /** Last use, ms since epoch — the LRU order. */
  usedAt: number
}

interface StoredPair {
  chatSessionId: string
  usedAt: number
}

interface Blob {
  pairs: Record<string, StoredPair>
  windows: Record<string, StoredWindow>
}

interface Cache {
  owner: string
  pairs: Map<string, StoredPair>
  windows: Map<string, StoredWindow>
}

let cache: Cache | null = null
let flushTimer: ReturnType<typeof setTimeout> | null = null

function storage(): Storage | null {
  try {
    return window.localStorage
  } catch {
    return null
  }
}

const keyFor = (owner: string): string => `${KEY_PREFIX}.${owner}`

/** A row this cache can render — the fields the transcript is keyed on. */
function asRow(value: unknown): ChatMessageRow | null {
  if (!value || typeof value !== 'object') return null
  const { seq, kind, body } = value as Record<string, unknown>
  if (typeof seq !== 'number' || typeof kind !== 'string' || typeof body !== 'string') return null
  return value as ChatMessageRow
}

function asWindow(value: unknown): StoredWindow | null {
  if (!value || typeof value !== 'object') return null
  const { messages, total, usedAt } = value as Record<string, unknown>
  if (!Array.isArray(messages)) return null
  const rows: ChatMessageRow[] = []
  for (const raw of messages) {
    const row = asRow(raw)
    if (!row) return null
    rows.push(row)
  }
  return {
    messages: rows,
    total: typeof total === 'number' ? total : rows.length,
    usedAt: typeof usedAt === 'number' ? usedAt : 0,
  }
}

/** The cache for `owner`, read from storage on first use. `null` when there is
 *  no account to scope it to — an unscoped transcript cache is not written. */
function load(owner: string): Cache | null {
  if (!owner) return null
  if (cache && cache.owner === owner) return cache
  const next: Cache = { owner, pairs: new Map(), windows: new Map() }
  cache = next
  const raw = storage()?.getItem(keyFor(owner))
  if (!raw) return next
  try {
    const blob = JSON.parse(raw) as Partial<Blob>
    if (blob && typeof blob === 'object') {
      for (const [agentId, pair] of Object.entries(blob.pairs ?? {})) {
        const id = (pair as StoredPair | null)?.chatSessionId
        if (typeof id !== 'string' || !id) continue
        const usedAt = (pair as StoredPair).usedAt
        next.pairs.set(agentId, { chatSessionId: id, usedAt: typeof usedAt === 'number' ? usedAt : 0 })
      }
      for (const [sessionId, value] of Object.entries(blob.windows ?? {})) {
        const win = asWindow(value)
        if (win) next.windows.set(sessionId, win)
      }
    }
  } catch {
    /* corrupt blob — start empty rather than fail the render */
  }
  return next
}

/** Characters an entry costs in the persisted JSON. */
const sizeOf = (sessionId: string, win: StoredWindow): number =>
  sessionId.length + JSON.stringify(win).length + 16

/** Drop least-recently-used windows until the cache fits its budgets. Windows
 *  only: a pair mapping is a few bytes and is what makes the first frame
 *  possible at all. */
function evict(map: Map<string, StoredWindow>): void {
  let total = 0
  for (const [id, win] of map) total += sizeOf(id, win)
  if (map.size <= MAX_SESSIONS && total <= MAX_CHARS) return
  const byAge = [...map.entries()].sort((a, b) => a[1].usedAt - b[1].usedAt)
  for (const [id, win] of byAge) {
    if (map.size <= MAX_SESSIONS && total <= MAX_CHARS) break
    map.delete(id)
    total -= sizeOf(id, win)
  }
}

/** Write `c` to storage. False when the WebView refused (quota). */
function persist(store: Storage, c: Cache): boolean {
  const blob: Blob = { pairs: {}, windows: {} }
  for (const [agentId, pair] of c.pairs) blob.pairs[agentId] = pair
  for (const [sessionId, win] of c.windows) blob.windows[sessionId] = win
  try {
    store.setItem(keyFor(c.owner), JSON.stringify(blob))
    return true
  } catch {
    return false
  }
}

/** Write the cache to storage now. Exported for the tests. */
export function flushSessionWindowCache(): void {
  if (flushTimer !== null) {
    clearTimeout(flushTimer)
    flushTimer = null
  }
  const store = storage()
  if (!store || !cache) return
  evict(cache.windows)
  if (persist(store, cache)) return

  // Refused: shed the oldest half of the windows and try once more. The
  // in-memory copy still serves this session either way.
  const oldest = [...cache.windows.entries()]
    .sort((a, b) => a[1].usedAt - b[1].usedAt)
    .slice(0, Math.ceil(cache.windows.size / 2))
  for (const [id] of oldest) cache.windows.delete(id)
  if (persist(store, cache)) return
  try {
    store.removeItem(keyFor(cache.owner))
  } catch {
    /* ignore */
  }
}

function scheduleFlush(): void {
  if (flushTimer !== null) return
  flushTimer = setTimeout(() => {
    flushTimer = null
    flushSessionWindowCache()
  }, FLUSH_DELAY_MS)
}

/** The Chat session this device last resolved for `agentId`, or `null`. */
export function getCachedPairSession(owner: string, agentId: string): string | null {
  const entry = load(owner)?.pairs.get(agentId)
  if (!entry) return null
  entry.usedAt = Date.now()
  return entry.chatSessionId
}

/** Remember the Chat session a bot's 1:1 surface resolved to. */
export function putCachedPairSession(owner: string, agentId: string, chatSessionId: string): void {
  const c = load(owner)
  if (!c || !agentId || !chatSessionId) return
  const held = c.pairs.get(agentId)
  if (held && held.chatSessionId === chatSessionId) {
    held.usedAt = Date.now()
    return
  }
  c.pairs.set(agentId, { chatSessionId, usedAt: Date.now() })
  scheduleFlush()
}

/** Forget a pair mapping the service says is gone. */
export function dropCachedPairSession(owner: string, agentId: string): void {
  const c = load(owner)
  if (!c || !c.pairs.delete(agentId)) return
  scheduleFlush()
}

/** The cached window for `chatSessionId`, or `null`. */
export function getCachedWindow(owner: string, chatSessionId: string): CachedWindow | null {
  const entry = load(owner)?.windows.get(chatSessionId)
  if (!entry) return null
  entry.usedAt = Date.now()
  return { messages: entry.messages, total: entry.total }
}

/** Remember the page just rendered for `chatSessionId`. */
export function putCachedWindow(
  owner: string,
  chatSessionId: string,
  window: CachedWindow,
): void {
  const c = load(owner)
  if (!c || !chatSessionId || window.messages.length === 0) return
  c.windows.set(chatSessionId, {
    messages: window.messages,
    total: window.total,
    usedAt: Date.now(),
  })
  scheduleFlush()
}

/** Forget one session's rows. */
export function dropCachedWindow(owner: string, chatSessionId: string): void {
  const c = load(owner)
  if (!c || !c.windows.delete(chatSessionId)) return
  scheduleFlush()
}

/** Forget everything this account cached. The cache is derived data. */
export function clearSessionWindowCache(owner: string): void {
  if (cache && cache.owner === owner) cache = null
  if (flushTimer !== null) {
    clearTimeout(flushTimer)
    flushTimer = null
  }
  try {
    storage()?.removeItem(keyFor(owner))
  } catch {
    /* ignore */
  }
}
