/**
 * `RoundCardDock` — the round's pending decision, parked above the composer
 * (ADR-135 D25 N3; the mobile twin of Desktop's `ChatAskDock`/`RoundCardDock`).
 *
 * The card used to live inside the run block. The block is gone (a delegation
 * bubble has no fold to park anything in) and the decision had to stay
 * ANSWERABLE: it is the surface's job, not the bubble's — the bubble may be
 * hundreds of rows up, or scrolled away, while the human sits at the composer.
 *
 * Answering is unchanged: an approval / ask posts to the execution session's
 * own write entry (`sendApproval` / `sendAnswer`, where the owner check
 * already runs) and no chat row is written for the decision; a `pause` is not
 * an answer at all — it addresses the composer at that round (D6 level 1).
 */

import { memo, useState } from 'react'
import { renderMarkdown } from '../lib/markdown'
import { sendAnswer, sendApproval } from '../lib/api'
import { truncateLabel } from '../lib/chatBlocks'
import type { DockedRoundCard } from '../lib/chatTranscriptGroups'
import type { BlockCard } from '../lib/types'
import { useChatBlockStore } from '../stores/chatBlockStore'
import { useChatStore } from '../stores/chatStore'
import { Sheet } from './ui'
import { t as tr } from '../i18n'

export interface RoundCardDockProps {
  /** The round whose decision the surface is parked on, or none. */
  docked: DockedRoundCard | null
  /** The Chat the block read is participation-checked against (D10). */
  chatSessionId: string
  /** D10's read/write split — the question shows either way, the buttons do
   *  not. Absent means "this viewer may answer". */
  canAnswer?: boolean
  /** Address the composer at this round — what a `pause` card's continue rides. */
  onReplyToRound: (rowId: string, quote: string) => void
}

export const RoundCardDock = memo(function RoundCardDock({
  docked,
  chatSessionId,
  canAnswer = true,
  onReplyToRound,
}: RoundCardDockProps) {
  if (!docked) return null
  const { card, block, round } = docked
  const rowId = round.roundRow.meta?.message_id ?? ''
  if (card.kind === 'pause') {
    return (
      <div className="chat-block-card" data-testid="chat-round-card-dock">
        <div className="chat-block-card-static">
          <span className="chat-block-card-tag">{tr('步骤确认')}</span>
          <span className="chat-block-card-text">{truncateLabel(card.prompt ?? '')}</span>
        </div>
        {canAnswer ? (
          <button
            type="button"
            className="chat-block-continue"
            data-testid="block-reply"
            onClick={() => onReplyToRound(rowId, card.prompt ?? '')}
          >
            {tr('继续执行')}
          </button>
        ) : null}
      </div>
    )
  }
  if (!canAnswer) {
    return (
      <div className="chat-block-card" data-testid="chat-round-card-dock">
        <div className="chat-block-card-static">
          <span className="chat-block-card-tag">{cardLabel(card)}</span>
          <span className="chat-block-card-text">{truncateLabel(card.prompt ?? '')}</span>
        </div>
        <div className="chat-block-card-note">{tr('只有发起本轮的人可以回复')}</div>
      </div>
    )
  }
  return (
    <AnswerableCard
      card={card}
      instanceId={block.instanceId}
      execSid={block.execSessionId}
      chatSessionId={chatSessionId}
      blockRef={round.ref}
    />
  )
})

/** The label a parked decision wears on its collapsed line. */
function cardLabel(card: BlockCard): string {
  return card.kind === 'approval' ? tr('需要审批') : card.kind === 'ask_question' ? tr('Bot 询问') : tr('步骤确认')
}

interface AnswerableProps {
  card: BlockCard
  instanceId: string
  execSid: string
  chatSessionId: string
  /** This round's ref: the answered round is the one re-read. */
  blockRef: string
}

/** The answerable form: one line above the composer, its buttons in a bottom
 *  sheet (§6.5) — on a thumb-sized screen the tap that approves a tool call
 *  must not be reachable by accident. */
function AnswerableCard({ card, instanceId, execSid, chatSessionId, blockRef }: AnswerableProps) {
  const [sheet, setSheet] = useState(false)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)

  const post = async (run: () => Promise<void>) => {
    setBusy(true)
    setFailed(false)
    try {
      await run()
      // The execution view keeps its own copy of the pending request; clear it
      // only when it IS this request (see `dismissAnsweredCard`).
      useChatStore.getState().dismissAnsweredCard(instanceId, execSid, card.request_id)
      // Re-read this round, so the answered card leaves the surface on the
      // decision rather than on the next projection that happens to arrive.
      useChatBlockStore.getState().reload(chatSessionId, [blockRef])
      setSheet(false)
    } catch {
      // The card stays: the round is still parked on the question, and a silent
      // failure would strand the human with a button that did nothing.
      setFailed(true)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="chat-block-card" data-testid="chat-round-card-dock">
      <button
        type="button"
        className="chat-block-card-btn"
        data-testid="block-card-open"
        onClick={() => setSheet(true)}
      >
        <span className="chat-block-card-tag">{cardLabel(card)}</span>
        <span className="chat-block-card-text">{truncateLabel(card.prompt ?? '')}</span>
        <span className="chat-block-card-go">{tr('去回复')}</span>
      </button>
      {sheet ? (
        <CardSheet
          card={card}
          busy={busy}
          failed={failed}
          onClose={() => setSheet(false)}
          onApprove={(approved) => void post(() => sendApproval(instanceId, execSid, card.request_id, approved))}
          onAnswer={(answer) => void post(() => sendAnswer(instanceId, execSid, card.request_id, answer))}
        />
      ) : null}
    </div>
  )
}

/** The sheet's answer surface (§6.5). Approval offers exactly two decisions;
 *  an `ask_question` offers its labels plus free text. */
function CardSheet({
  card,
  busy,
  failed,
  onClose,
  onApprove,
  onAnswer,
}: {
  card: BlockCard
  busy: boolean
  failed: boolean
  onClose: () => void
  onApprove: (approved: boolean) => void
  onAnswer: (answer: string) => void
}) {
  const [free, setFree] = useState('')
  const options = card.options ?? []
  return (
    <Sheet open onClose={onClose} title={card.kind === 'approval' ? tr('允许执行？') : tr('需要你的回答')} className="sheet-chat">
      {card.prompt ? <div className="chat-sheet-question">{renderMarkdown(card.prompt)}</div> : null}
      {card.kind === 'approval' ? (
        <div className="chat-sheet-row">
          <button type="button" className="chat-sheet-option is-primary" disabled={busy} onClick={() => onApprove(true)}>
            {tr('批准')}
          </button>
          <button type="button" className="chat-sheet-option" disabled={busy} onClick={() => onApprove(false)}>
            {tr('拒绝')}
          </button>
        </div>
      ) : (
        <>
          {options.map((opt) => (
            <button key={opt} type="button" className="chat-sheet-option" disabled={busy} onClick={() => onAnswer(opt)}>
              {opt}
            </button>
          ))}
          <div className="chat-sheet-free">
            <input
              className="chat-sheet-input"
              placeholder={tr('自由回答')}
              aria-label={tr('自由回答')}
              value={free}
              onChange={(e) => setFree(e.target.value)}
            />
            <button
              type="button"
              className="chat-sheet-send"
              disabled={busy || !free.trim()}
              onClick={() => {
                onAnswer(free.trim())
                setFree('')
              }}
            >
              {tr('发送')}
            </button>
          </div>
        </>
      )}
      {failed ? <div className="chat-sheet-failed">{tr('回复未能发送，请重试')}</div> : null}
    </Sheet>
  )
}
