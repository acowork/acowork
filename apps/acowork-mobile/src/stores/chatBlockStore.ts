/**
 * Execution-block store (ADR-106 D3/D5/D9) — the mobile twin of Desktop's
 * `chatBlockStore`.
 *
 * The transcript renders one block per EXECUTION SESSION (ADR-106's presentation
 * contract), so a block asks for every round its session has in the loaded
 * window. One HTTP call per ref would be a request storm on scroll, so reads are
 * BATCHED per chat: whichever component asks first queues the refs, and the
 * queue flushes on a frame timer with the refs this chat does not already hold.
 *
 * What is deliberately NOT here: any invalidation of a terminal block. D5 gives
 * the cache no invalidation path because a terminal projection cannot change, so
 * the re-reads are a mounted block's own mount read, the chat log gaining a row
 * ([`noteChatRows`] — ADR-135 §9's signal), and an explicit retry on an
 * `unreachable` one. There is no interval and no round doorbell.
 *
 * Mobile difference worth naming: the read goes through `lib/api.ts` (the one
 * authenticated ladder this app owns), so a 401 mid-scroll rotates and replays
 * instead of dropping the block.
 */

import { useEffect, useMemo } from 'react'
import { create } from 'zustand'
import { fetchChatBlocks } from '../lib/api'
import type { ChatBlockEntry } from '../lib/types'

/** Batch window: refs requested during one render pass ride one request. */
const BATCH_MS = 16

interface ChatBlockState {
  /** By ref (`instance|session|round`) — a ref names one round of one session,
   *  so it cannot collide across chats. */
  blocks: Record<string, ChatBlockEntry>
  /** Refs queued for the next batch, by chat. */
  pending: Record<string, Set<string>>
  /** Chats with a request in flight, so a flush while one is running does not
   *  re-issue the same refs. */
  inFlight: Record<string, boolean>
  /** Queue refs this chat needs but does not hold yet. */
  ensure: (chatId: string, refs: string[]) => void
  /** Re-read refs regardless of what is held (a new chat row, an explicit retry). */
  reload: (chatId: string, refs: string[]) => void
}

const timers = new Map<string, ReturnType<typeof setTimeout>>()

/** Mounted readers: chat → ref → the hook keys watching that ref.
 *
 *  A chat gaining rows names a Chat, not a block, and the store holds no
 *  chat → refs map of its own (the transcript owns that knowledge). Without this
 *  registry the row signal would have to request blocks nobody is looking at, or
 *  be dropped; with it, a new row re-reads exactly the blocks that chat has
 *  mounted. Held outside the store because it is component lifetime, not cache
 *  content — putting it in state would re-render every block on every mount. */
const watchers = new Map<string, Map<string, Set<string>>>()

function watchRefs(chatId: string, refs: string[], key: string) {
  let byRef = watchers.get(chatId)
  if (!byRef) {
    byRef = new Map()
    watchers.set(chatId, byRef)
  }
  for (const ref of refs) {
    const holders = byRef.get(ref) ?? new Set<string>()
    holders.add(key)
    byRef.set(ref, holders)
  }
}

function unwatchRefs(chatId: string, refs: string[], key: string) {
  const byRef = watchers.get(chatId)
  if (!byRef) return
  for (const ref of refs) {
    const holders = byRef.get(ref)
    if (!holders) continue
    holders.delete(key)
    if (holders.size === 0) byRef.delete(ref)
  }
  if (byRef.size === 0) watchers.delete(chatId)
}

export const useChatBlockStore = create<ChatBlockState>((set, get) => {
  const flush = (chatId: string) => {
    timers.delete(chatId)
    const state = get()
    if (state.inFlight[chatId]) {
      // Still busy: keep the queue for the next tick rather than dropping the
      // refs, which is what would leave a rendered block empty forever.
      const again = setTimeout(() => flush(chatId), BATCH_MS)
      timers.set(chatId, again)
      return
    }
    const queue = state.pending[chatId]
    if (!queue || queue.size === 0) return
    const refs = [...queue]
    const nextPending = { ...get().pending }
    delete nextPending[chatId]
    set({ pending: nextPending, inFlight: { ...get().inFlight, [chatId]: true } })
    fetchChatBlocks(refs)
      .then((entries) => {
        const held = { ...get().blocks }
        for (const e of entries) held[e.ref] = e
        set({ blocks: held })
      })
      .catch((err: unknown) => {
        // The batch failed, not the block: report each requested ref as
        // unreachable (which renders the retry affordance) rather than leaving
        // it absent, which a surface would read as "no block exists".
        const detail = err instanceof Error ? err.message : String(err)
        const held = { ...get().blocks }
        for (const ref of refs) {
          if (held[ref]?.status === 'ok') continue
          const parts = ref.split('|')
          held[ref] = {
            ref,
            agent_instance_id: parts[0] ?? '',
            agent_session_id: parts[1] ?? '',
            round_id: parts[2] ?? '',
            status: 'unreachable',
            detail,
          }
        }
        set({ blocks: held })
      })
      .finally(() => {
        set({ inFlight: { ...get().inFlight, [chatId]: false } })
        if ((get().pending[chatId]?.size ?? 0) > 0) {
          timers.set(chatId, setTimeout(() => flush(chatId), BATCH_MS))
        }
      })
  }

  const queueRefs = (chatId: string, refs: string[], force: boolean) => {
    if (!chatId || refs.length === 0) return
    const state = get()
    const held = state.blocks
    const wanted = refs.filter(
      (r) => force || !held[r] || held[r]!.status !== 'ok' || isLiveBlock(held[r]!),
    )
    if (wanted.length === 0) return
    const queue = new Set(state.pending[chatId] ?? [])
    wanted.forEach((r) => queue.add(r))
    set({ pending: { ...state.pending, [chatId]: queue } })
    // Re-arm, never skip (the desktop twin's rule): a map entry that outlives its
    // timer would wedge this chat's reads forever, because the guard would
    // refuse to schedule while nothing is left to flush the queue.
    const stale = timers.get(chatId)
    if (stale) clearTimeout(stale)
    timers.set(chatId, setTimeout(() => flush(chatId), BATCH_MS))
  }

  return {
    blocks: {},
    pending: {},
    inFlight: {},
    ensure: (chatId, refs) => queueRefs(chatId, refs, false),
    reload: (chatId, refs) => queueRefs(chatId, refs, true),
  }
})

/** Delimiter for the ref-set keys below. Refs are `instance|session|round`, so
 *  `|` is taken; a newline cannot appear in an id and keeps the key readable. */
const REF_SET_SEP = '\n'

/** Is this held block still able to change on its own? Same rule as Desktop's
 *  twin: a round that has not reached a terminal state, that still offers a card,
 *  or that is terminal with no answer (the shape a read takes when the execution
 *  record lost its answer coordinate) is provisional, not history. */
function isLiveBlock(e: ChatBlockEntry): boolean {
  if (e.status !== 'ok') return false
  const p = e.projection
  if (!p) return true
  if (p.terminal === false || p.card) return true
  return !p.answer?.body
}

/**
 * The refs of one block, read on demand (ADR-106 D3/D5/D9).
 *
 * A block is a whole EXECUTION SESSION, so it owns several rounds and needs them
 * all to draw its lines: it asks once for its whole ref list, and the reads are
 * batched per chat — N rounds in one render pass are one request, not N. The
 * list is joined into a string key because the caller rebuilds the array on every
 * render: the effect dependencies and the store read must ride the CONTENT, not
 * the identity.
 *
 * Re-read rule: an unsettled ref (unread / not-`ok` / still live) is re-read on
 * mount and whenever the chat log gains a row ([`noteChatRows`]) — there is no
 * timer and no doorbell. An in-progress block that never re-reads looks frozen,
 * and a finished one that keeps re-reading is a client that does not believe
 * history (D5).
 */
export function useChatBlocks(
  chatId: string,
  refs: readonly string[],
): Record<string, ChatBlockEntry | undefined> {
  const ensure = useChatBlockStore((s) => s.ensure)
  // The whole record, not a derived object: a selector that built a new object
  // per call would re-render the block on every store tick.
  const blocks = useChatBlockStore((s) => s.blocks)
  const key = refs.join(REF_SET_SEP)

  const entries = useMemo(() => {
    const out: Record<string, ChatBlockEntry | undefined> = {}
    if (!key) return out
    for (const ref of key.split(REF_SET_SEP)) out[ref] = blocks[ref]
    return out
  }, [blocks, key])

  useEffect(() => {
    if (!chatId || !key) return
    ensure(chatId, key.split(REF_SET_SEP))
  }, [chatId, key, ensure])

  // Registration is on mount, not on `pending`: a round that parks on a card
  // (`terminal = false`) is not pending-by-cache-status yet, and a block that
  // has not asked is exactly the one a signal must reach.
  useEffect(() => {
    if (!chatId || !key) return
    const refsList = key.split(REF_SET_SEP)
    watchRefs(chatId, refsList, key)
    return () => unwatchRefs(chatId, refsList, key)
  }, [chatId, key])

  return entries
}

/** The Chat log gained rows — re-read the live blocks this chat has mounted.
 *
 *  ADR-135 §9: the chat agent writes a row when its turn ends (D22 — receipt and
 *  answer alike), so a new row IS the signal that a run bubble may have settled
 *  — no round doorbell needed for that transition, and no runtime machinery:
 *  the stream the surface already reads is the signal. Mobile's row arrival is
 *  `chatSessionStore.refresh`, the same place the transcript's tail is replaced.
 *
 *  Re-reads only blocks that can still change (`isLiveBlock` / unread / missed),
 *  so a settled block costs nothing (D5 — a finished round is history), and only
 *  blocks a mounted surface is showing: a chat that is not on screen asks for
 *  nothing. Returns how many refs were queued — what makes the wake measurable in
 *  a test.
 */
export function noteChatRows(chatId: string): number {
  const watched = watchers.get(chatId)
  if (!watched || watched.size === 0) return 0
  const blocks = useChatBlockStore.getState().blocks
  const live = [...watched.keys()].filter(
    (ref) => !blocks[ref] || blocks[ref]!.status !== 'ok' || isLiveBlock(blocks[ref]!),
  )
  if (live.length === 0) return 0
  useChatBlockStore.getState().reload(chatId, live)
  return live.length
}
