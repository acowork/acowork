/**
 * ADR-135 §9 / D22: map a user-service Chat log id → the chat host's
 * conversation session UUID. The Chat surfaces key on the former; live
 * `session_state` publishes under the latter. One hop, no side table.
 *
 * The resolve costs one HTTP round trip per (agent, chat) pair and never
 * changes once answered, so it is cached for the process lifetime — entering
 * the same Chat twice resolves once. A `null` answer is NOT cached: a host the
 * Runtime opens later (the first delegation creates it) must still be found.
 */

import { resolveChatHostSession } from './api'

const cache = new Map<string, string>()
/** In-flight resolves, so two mounts of one Chat share the one request. */
const inflight = new Map<string, Promise<string | null>>()

function cacheKey(agentId: string, chatSessionId: string): string {
  return `${agentId}|${chatSessionId}`
}

/** Record a host id learned elsewhere (e.g. a row's `meta.chat_session_id`). */
export function rememberChatHostSessionId(
  agentId: string,
  chatSessionId: string,
  hostSessionId: string,
): void {
  const chat = chatSessionId.trim()
  const host = hostSessionId.trim()
  if (!agentId || !chat || !host) return
  cache.set(cacheKey(agentId, chat), host)
}

/** The cached host id, or null when this Chat has not been resolved yet. */
export function peekChatHostSessionId(agentId: string, chatSessionId: string): string | null {
  return cache.get(cacheKey(agentId, chatSessionId)) ?? null
}

export async function resolveChatHostSessionId(
  agentId: string,
  chatSessionId: string,
): Promise<string | null> {
  const chat = chatSessionId.trim()
  if (!agentId || !chat) return null
  const key = cacheKey(agentId, chat)
  const cached = cache.get(key)
  if (cached) return cached
  const running = inflight.get(key)
  if (running) return running
  const job = resolveChatHostSession(agentId, chat)
    .then((sid) => {
      if (sid) cache.set(key, sid)
      return sid
    })
    .finally(() => {
      inflight.delete(key)
    })
  inflight.set(key, job)
  return job
}

/** Test seam: the cache is process-lifetime state. */
export function _resetChatHostSessionsForTests(): void {
  cache.clear()
  inflight.clear()
}
