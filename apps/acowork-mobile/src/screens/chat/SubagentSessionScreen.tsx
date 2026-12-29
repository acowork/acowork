/**
 * A worker sub-session, read-only, full page (ADR-135 §9 / D12 U3, the mobile
 * spelling of Desktop's `ChildSessionView`).
 *
 * Whole page rather than a sheet, and pushed onto the chat tab's own stack:
 * a worker transcript is a place a reader goes and comes back from, and the
 * back gesture must land on the execution session that opened it. There is no
 * composer and no write path — the child is the worker's, the parent is the
 * only session a human writes to.
 *
 * The read goes to `…/subagents/{name}/sessions/{sid}/messages`; the primary
 * `/sessions/{sid}` route 404s for a child, which is why this screen exists.
 */

import { useEffect, useState } from 'react'
import { useNavStore } from '../../stores/navStore'
import { useSubagentCapsuleStore } from '../../stores/subagentCapsuleStore'
import { fetchSubagentSessionMessages } from '../../lib/api'
import { NavBar } from '../../components/NavBar'
import { Banner } from '../../components/ui'
import { Bubble } from '../../components/Bubble'
import { ExploreBlock } from '../../components/ExploreBlock'
import { EdgeSwipe } from '../../components/EdgeSwipe'
import { foldToolCalls, type RenderItem } from './ChatDetailScreen'
import { daySeparator, timeGapSeparator } from '../../lib/time'
import { t as tr } from '../../i18n'
import type { ChatMessage } from '../../lib/types'

export function SubagentSessionScreen() {
  const pop = useNavStore((s) => s.pop)
  const view = useSubagentCapsuleStore((s) => s.view)
  const [messages, setMessages] = useState<ChatMessage[] | null>(null)
  const [gone, setGone] = useState(false)

  const agentId = view?.agentId
  const name = view?.name
  const sessionId = view?.sessionId

  useEffect(() => {
    if (!agentId || !name || !sessionId) return
    let cancelled = false
    setMessages(null)
    setGone(false)
    void fetchSubagentSessionMessages(agentId, name, sessionId).then((rows) => {
      if (cancelled) return
      // An unreadable child (host reclaimed, session pruned) is a stated fact,
      // never an empty transcript that reads as "it did nothing".
      if (rows === null) setGone(true)
      setMessages(rows ?? [])
    })
    return () => {
      cancelled = true
    }
  }, [agentId, name, sessionId])

  // A worker item (a nested delegation inside a child) has no bubble here:
  // this page is the child's own transcript, and its own workers are its
  // business.
  type PageItem = Exclude<RenderItem, { type: 'worker' }>
  const items: PageItem[] = (messages ? foldToolCalls(messages) : []).filter(
    (it): it is PageItem => it.type !== 'worker',
  )

  return (
    <EdgeSwipe onBack={() => pop()}>
      <div className="screen">
        <NavBar onBack={() => pop()} title={name ?? tr('子会话')} />
        <Banner tone="info">{tr('只读')}</Banner>
        <div className="scroll scroll-chat" data-testid="subagent-transcript">
          {messages === null && !gone ? <div className="empty-state">{tr('载入中…')}</div> : null}
          {gone ? <div className="empty-state">{tr('该子会话已不可用')}</div> : null}
          {messages !== null && !gone && items.length === 0 ? (
            <div className="empty-state">{tr('还没有消息')}</div>
          ) : null}
          {items.map((item, i) => {
            const first: ChatMessage = item.type === 'msg' ? item.msg : item.items[0]!
            const prev = i > 0 ? items[i - 1]! : null
            const prevTs = prev ? (prev.type === 'msg' ? prev.msg.created_at : prev.items[prev.items.length - 1]!.created_at) : null
            const sep = daySeparator(prevTs, first.created_at) ?? timeGapSeparator(prevTs, first.created_at)
            return (
              <div key={item.type === 'explore' ? `explore-${item.items[0]!.id}` : item.msg.id}>
                {sep ? <div className="time-sep">{sep}</div> : null}
                <div className={`msg-group${first.role === 'user' ? ' msg-group-self' : ' msg-group-peer'}`}>
                  <div className="msg-stack">
                    {item.type === 'explore' ? (
                      <ExploreBlock items={item.items} />
                    ) : (
                      <Bubble msg={item.msg} literal={item.msg.role === 'user'} />
                    )}
                  </div>
                </div>
              </div>
            )
          })}
        </div>
      </div>
    </EdgeSwipe>
  )
}
