/**
 * The worker delegation bubble drawn inside an execution transcript
 * (ADR-135 §9 / D25, mobile twin of Desktop's `DelegationBubble` on the
 * execute surface).
 *
 * Reverse discipline, the same one D25 puts on the chat face: a worker bubble
 * carries the callee and its state and NOTHING else — no fold, no "continue
 * running here" box, no deliverables row. Everything it does is in the child
 * session, which opens read-only by tapping it.
 */

import { t as tr } from '../i18n'
import { DelegationBubble } from './ChatRunBubble'
import { isWorking, needsAttention, type SessionStatusFact } from '../lib/sessionAttention'

/** The state word for a child session: the fleet `session_state` fact when the
 *  Runtime publishes one, else what the transcript itself proves (a receipt
 *  came back, or the call is still open). */
export function workerStateWord(
  fact: SessionStatusFact | null | undefined,
  hasResult: boolean,
): string {
  if (fact) {
    if (fact.status === 'idle') return tr('已完成')
    if (isWorking(fact.status)) return tr('执行中')
  }
  return hasResult ? tr('已完成') : tr('执行中')
}

export interface WorkerBubbleProps {
  /** The subagent definition's name — the bubble's callee label. */
  name: string
  /** The worker's reply so far (the sync tool result's body). */
  reply?: string
  /** The child's published status fact, when there is one. */
  fact?: SessionStatusFact
  /** The `intent_send` call already returned. */
  hasResult: boolean
  onOpen?: () => void
}

export function WorkerBubble({
  name,
  reply,
  fact,
  hasResult,
  onOpen,
}: WorkerBubbleProps) {
  return (
    <div className="chat-run" data-testid="worker-bubble">
      <DelegationBubble
        callee={name}
        word={workerStateWord(fact, hasResult)}
        summary={reply ?? ''}
        attention={needsAttention(fact)}
        onOpen={onOpen}
      />
    </div>
  )
}
