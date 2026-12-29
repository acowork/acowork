/**
 * ADR-135 D25 (mobile): one chat→execute delegation, drawn where its turn's
 * chat row stands — the mobile twin of Desktop's `ChatExecuteEventGroupView`.
 *
 * Mobile difference, deliberate: a whole delegation is ONE bubble, not one
 * card per event. On a 390pt screen the dispatch and its receipt are the same
 * fact arriving twice, so the bubble wears the LATEST one's state word and
 * updates in place as the receipt lands (`已派发任务` → `已完成` / `未完成`).
 *
 * Nothing here may grow a fold, a reply box or a deliverables row — D25's
 * bubble grammar is the whole vocabulary.
 */

import { memo, type ReactNode } from 'react'
import { t as tr } from '../i18n'
import { DelegationBubble } from './ChatRunBubble'
import type { ChatExecuteEventGroup, ChatExecuteEventKind } from '../lib/chatExecuteEvents'

function stateWord(kind: ChatExecuteEventKind): string {
  switch (kind) {
    case 'done':
      return tr('已完成')
    case 'failed':
      return tr('未完成')
    default:
      return tr('已派发任务')
  }
}

export interface ChatExecuteEventBubbleProps {
  group: ChatExecuteEventGroup
  /** Avatar + name above the bubble, the header a message bubble wears. */
  showHeader?: boolean
  showHeaderAvatar?: ReactNode
  agentName?: string
  /** Open the delegation's execution session (the existing session screen). */
  onOpen: (agentId: string, execSessionId: string) => void
}

export const ChatExecuteEventBubble = memo(function ChatExecuteEventBubble({
  group,
  showHeader = true,
  showHeaderAvatar,
  agentName = '',
  onOpen,
}: ChatExecuteEventBubbleProps) {
  // The events arrive in log order: dispatch first, its receipt after. The
  // bubble speaks the newest one and nothing else changes.
  const latest = group.events[group.events.length - 1]
  if (!latest) return null
  const { sessionId } = group
  return (
    <div className="chat-run" data-testid="exec-event-bubble" data-call={group.callId}>
      <div className={`msg-group msg-group-peer${showHeader ? '' : ' msg-group-cont'}`}>
        {showHeader ? (
          <div className="msg-header">
            <div className="msg-avatar">{showHeaderAvatar}</div>
            <div className="msg-sender">
              <span className="msg-sender-name">{agentName}</span>
            </div>
          </div>
        ) : null}
        <div className="msg-stack">
          <DelegationBubble
            callee={tr('执行会话')}
            word={stateWord(latest.kind)}
            summary={latest.summary ?? ''}
            onOpen={sessionId ? () => onOpen(group.agentId, sessionId) : undefined}
          />
        </div>
      </div>
    </div>
  )
})
