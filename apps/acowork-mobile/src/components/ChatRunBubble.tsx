/**
 * The chat surface's run bubble — the mobile twin of Desktop's
 * `ChatRunBubble` / `DelegationBubble` (ADR-135 D25, §9.10 R1).
 *
 * A chat run IS one delegation (chat → execute): the reference row names a
 * child session, the child holds the work. `ChatExecutionBlock` drew that same
 * fact as a fold — steps, an action row, an answer bubble, an in-place reply
 * box — which is the grammar D25 N1 retired. What is left is the delegation
 * itself: the state word and the latest answer. Everything else lives in the
 * child and opens by tapping the bubble (the execution screen this app already
 * has), which is why nothing here may grow a fold, a composer or a per-round
 * list again.
 *
 * The state is the newest round's block read: `pending` is the only positive
 * evidence a round is still going (D9), and a round parked on a card is
 * waiting for the human instead (D8). The card itself is NOT drawn here — the
 * surface that owns the write entry docks it (`RoundCardDock`).
 */

import { memo, type ReactNode } from 'react'
import { Bot } from 'lucide-react'
import { t as tr } from '../i18n'
import { blockStatusText } from '../lib/chatBlocks'
import type { RunBlock } from '../lib/chatTranscriptGroups'
import type { ChatBlockEntry } from '../lib/types'

type Entries = Record<string, ChatBlockEntry | undefined>

/** The ADR-049 state vocabulary a delegation bubble speaks. */
export type RunState = 'idle' | 'running' | 'waiting_approval' | 'failed'

/** The newest round's read, in that vocabulary. An unread round claims nothing
 *  about liveness — no evidence, no "running". */
export function runState(block: RunBlock, entries: Entries): RunState {
  let entry: ChatBlockEntry | undefined
  for (let i = block.rounds.length - 1; i >= 0 && !entry; i -= 1) {
    entry = entries[block.rounds[i]!.ref]
  }
  if (!entry) return 'idle'
  if (entry.status === 'pending') {
    return entry.projection?.card ? 'waiting_approval' : 'running'
  }
  // A round that cannot be read (a hole, an unreachable host) is not evidence
  // of work — the same answer Desktop's twin gives it.
  if (entry.status !== 'ok') return 'failed'
  switch (entry.projection?.status) {
    case 'in_progress':
      return 'running'
    case 'waiting':
      return 'waiting_approval'
    case 'failed':
    case 'aborted':
    case 'interrupted':
    case 'timeout':
      return 'failed'
    default:
      return 'idle'
  }
}

/** The run's last word: the newest round that has actually spoken. A round
 *  still working has not answered yet, so it does not blank the one before it. */
export function latestAnswer(block: RunBlock, entries: Entries): string {
  for (let i = block.rounds.length - 1; i >= 0; i -= 1) {
    const body = entries[block.rounds[i]!.ref]?.projection?.answer?.body.trim()
    if (body) return body
  }
  return ''
}

/** The state word, through the one outcome vocabulary the transcript already
 *  speaks (`lib/chatBlocks`), so the bubble and a centered status line cannot
 *  drift apart. */
function stateWord(state: RunState): string {
  const outcome =
    state === 'running'
      ? 'in_progress'
      : state === 'waiting_approval'
        ? 'waiting'
        : state === 'failed'
          ? 'failed'
          : 'completed'
  return blockStatusText(outcome)
}

export interface ChatRunBubbleProps {
  block: RunBlock
  /** Every round's block read, from the surface's single `useChatBlocks` call. */
  entries: Entries
  /** Avatar + name above the bubble, the header a message bubble wears. */
  showHeader?: boolean
  showHeaderAvatar?: ReactNode
  agentName?: string
  /** Opens the execution session that holds the work. */
  onOpen: (instanceId: string, execSessionId: string) => void
}

export const ChatRunBubble = memo(function ChatRunBubble({
  block,
  entries,
  showHeader = true,
  showHeaderAvatar,
  agentName = '',
  onOpen,
}: ChatRunBubbleProps) {
  const state = runState(block, entries)
  const summary = latestAnswer(block, entries)
  const word = stateWord(state)
  return (
    /* `data-session` is what a locate ("去续投", a source chip) scrolls to: the
     * bubble IS the run's place in the transcript now. */
    <div
      className="chat-run"
      data-testid="exec-bubble"
      data-session={`${block.instanceId}|${block.execSessionId}`}
      data-status={state}
    >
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
          <button
            type="button"
            className="delegation-bubble"
            onClick={() => onOpen(block.instanceId, block.execSessionId)}
          >
            <span className="delegation-head">
              <Bot className="delegation-icon" aria-hidden />
              <span className="delegation-callee">{tr('执行会话')}</span>
              <span className={`delegation-state${state === 'waiting_approval' ? ' is-attention' : ''}`}>
                {word}
              </span>
            </span>
            <span className="delegation-body">{summary || word}</span>
          </button>
        </div>
      </div>
    </div>
  )
})
