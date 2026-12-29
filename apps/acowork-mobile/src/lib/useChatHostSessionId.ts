/**
 * Chat-host session coordinates (ADR-135 §9 / D22, mobile twin of Desktop's
 * `hooks/useChatHostSessionId`).
 *
 * The host UUID is resolved once per (agent, chat) pair and cached in
 * `lib/chatHostSession`; the live `session_state` behind it is read off
 * `agentStore.sessionStatuses` — the fleet-wide `…/sessions/+/state` push this
 * app already subscribes to. No second usage pipeline is introduced: the same
 * fact that ticks the inbox dot is what the Chat surface reads.
 */

import { useEffect, useState } from 'react'
import { peekChatHostSessionId, resolveChatHostSessionId } from './chatHostSession'
import { useAgentStore } from '../stores/agentStore'
import { isWorking, type SessionStatusFact } from './sessionAttention'

/** Sync-seed from the cache so a remount paints with the host it already knows. */
function seed(agentIds: readonly string[], chatSessionId: string): Record<string, string> {
  const out: Record<string, string> = {}
  for (const id of agentIds) {
    const known = peekChatHostSessionId(id, chatSessionId)
    if (known) out[id] = known
  }
  return out
}

function sameMap(a: Record<string, string>, b: Record<string, string>): boolean {
  const keys = Object.keys(b)
  return keys.length === Object.keys(a).length && keys.every((k) => a[k] === b[k])
}

/**
 * Host UUID per roster member for one Chat log.
 *
 * A 1:1 Chat has a roster of one; a group resolves one host per agent that
 * spoke. Agents whose Chat runs in a primary execution session simply have no
 * entry — the map missing an id IS the honest answer, not an error.
 */
export function useChatHostSessionMap(
  agentIds: readonly string[],
  chatSessionId: string | undefined,
): Record<string, string> {
  const [map, setMap] = useState<Record<string, string>>(() =>
    chatSessionId ? seed(agentIds, chatSessionId) : {},
  )
  // Joined keys, not the arrays: callers build both inline every render.
  const rosterKey = [...agentIds].sort().join(',')

  useEffect(() => {
    const ids = rosterKey ? rosterKey.split(',') : []
    if (!chatSessionId || ids.length === 0) {
      setMap((prev) => (Object.keys(prev).length === 0 ? prev : {}))
      return
    }
    const next = seed(ids, chatSessionId)
    setMap((prev) => (sameMap(prev, next) ? prev : next))
    let cancelled = false
    void Promise.all(
      ids.map(async (id) => {
        if (next[id]) return
        const sid = await resolveChatHostSessionId(id, chatSessionId)
        if (sid) next[id] = sid
      }),
    ).then(() => {
      if (!cancelled) setMap((prev) => (sameMap(prev, next) ? prev : { ...next }))
    })
    return () => {
      cancelled = true
    }
  }, [rosterKey, chatSessionId])

  return map
}

/** The single-agent form: the host UUID for one bot's Chat log, or null. */
export function useChatHostSessionId(
  agentId: string | undefined,
  chatSessionId: string | undefined,
): string | null {
  const ids = agentId ? [agentId] : []
  const map = useChatHostSessionMap(ids, chatSessionId)
  return (agentId && map[agentId]) || null
}

/**
 * The host's live status fact, straight off the presence push.
 *
 * `undefined` = no evidence (never published, host unknown): the caller must
 * fall back to its own claim rather than read it as idle.
 */
export function useChatHostStatus(
  agentId: string | undefined,
  hostSessionId: string | null | undefined,
): SessionStatusFact | undefined {
  return useAgentStore((s) =>
    agentId && hostSessionId ? s.sessionStatuses[agentId]?.[hostSessionId] : undefined,
  )
}

/** What one Chat surface may claim about the turn it is in. */
export interface HostTurnState {
  /** The turn is still going: the device's own claim, vetoed by an idle host.
   *  This is what the turn header names. */
  turnLive: boolean
  /** The backend really runs a turn — the composer's Send/Stop circle reads
   *  this one. Desktop's `isProcessing(sessionStatus)`: the POST this device
   *  has in flight is NOT a running turn, or a second tap on the circle (the
   *  draft is already gone) would stop the turn it just started. */
  running: boolean
  /** The "正在处理…" line and the one-step send's `interrupt`. The claim this
   *  device still holds counts here, so the line stays up between the POST
   *  and the host's own status. */
  working: boolean
}

/**
 * The turn's state, from the two evidences there are (D9, read both ways):
 *
 *   host running   → the turn is live even when this device sent nothing;
 *   host idle      → the turn is OVER, whatever the send claim still says;
 *   no host fact   → no evidence (unresolved host, or a Chat whose rounds run
 *                    in a primary execution session): the claim speaks alone,
 *                    exactly as before this change.
 */
export function hostTurnState(
  claimLive: boolean,
  hostFact: SessionStatusFact | undefined,
  sending: boolean,
): HostTurnState {
  const hostBusy = hostFact ? isWorking(hostFact.status) : null
  const turnLive = claimLive && hostBusy !== false
  const running = turnLive || hostBusy === true
  return { turnLive, running, working: sending || running }
}
