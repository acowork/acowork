/**
 * Every chat→execute delegation event the resolved host logs prove (ADR-135
 * D25, mobile twin of Desktop's `useChatExecuteEvents`).
 *
 * The host transcript lives under the chat subagent SessionManager — the
 * primary `/sessions/{sid}/messages` path 404s — and its receipts often land
 * after the host UUID first resolves, so a load that finds nothing polls
 * briefly and then stops. Once a delegation is on screen its facts never
 * change (a receipt is terminal), so there is nothing to keep polling for.
 */

import { useEffect, useMemo, useState } from 'react'
import { fetchSubagentSessionMessages } from './api'
import { collectChatExecuteEvents, NO_EVENTS, type ChatExecuteEvent } from './chatExecuteEvents'
import type { ChatMessage } from './types'

interface HostLog {
  agentId: string
  messages: ChatMessage[]
}

const NO_LOGS: HostLog[] = []
/** 5 s × 12 ≈ 1 min — the boot window a host's first receipt can land in. */
const RETRY_MS = 5000
const RETRY_MAX = 12

export function useChatExecuteEvents(hostMap: Record<string, string>): ChatExecuteEvent[] {
  const [logs, setLogs] = useState<HostLog[]>(NO_LOGS)
  // Joined, not the object: callers pass the live map straight in.
  const key = Object.entries(hostMap)
    .filter(([, sid]) => !!sid)
    .map(([agentId, sid]) => `${agentId}:${sid}`)
    .sort()
    .join(',')
  useEffect(() => {
    if (!key) {
      setLogs(NO_LOGS)
      return
    }
    let cancelled = false
    const pairs = key.split(',').map((k) => {
      const at = k.indexOf(':')
      return { agentId: k.slice(0, at), hostSessionId: k.slice(at + 1) }
    })
    let timer: ReturnType<typeof setInterval> | null = null
    const load = async (): Promise<boolean> => {
      const pages = await Promise.all(
        pairs.map((p) => fetchSubagentSessionMessages(p.agentId, 'chat', p.hostSessionId)),
      )
      if (cancelled) return false
      let found = false
      const next: HostLog[] = []
      pages.forEach((messages, i) => {
        if (!messages) return
        const agentId = pairs[i]!.agentId
        if (collectChatExecuteEvents(agentId, messages).length > 0) found = true
        next.push({ agentId, messages })
      })
      setLogs(next.length > 0 ? next : NO_LOGS)
      return found
    }
    void load().then((found) => {
      if (cancelled || found) return
      let attempts = 0
      timer = setInterval(() => {
        attempts += 1
        void load().then((hit) => {
          if ((hit || attempts >= RETRY_MAX) && timer) {
            clearInterval(timer)
            timer = null
          }
        })
      }, RETRY_MS)
    })
    return () => {
      cancelled = true
      if (timer) clearInterval(timer)
    }
  }, [key])

  return useMemo(() => {
    const all: ChatExecuteEvent[] = []
    for (const log of logs) all.push(...collectChatExecuteEvents(log.agentId, log.messages))
    return all.length > 0 ? all : NO_EVENTS
  }, [logs])
}
