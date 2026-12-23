/**
 * One chat bubble, shared by the agent and the human thread (design §4.3).
 *
 * The avatar / sender-name row is owned by the screen (ChatDetailScreen) so
 * that plain bubbles and ExploreBlocks align under the same left edge —
 * mirroring the desktop's grouped layout. This component renders only the
 * bubble body.
 */

import { t as tr } from '../i18n'
import { useState } from 'react'
import { renderMarkdown } from '../lib/markdown'
import type { ChatMessage } from '../lib/types'

/** Seconds or milliseconds → milliseconds. A ts under 1e11 is seconds. */
export function toMs(ts: number): number {
  return ts > 0 && ts < 1e11 ? ts * 1000 : ts
}

/** `payload` as written by `mapConversationEntries`. */
type ToolPayload = { type?: string; name?: string }

/** `literal` renders the body as plain text instead of markdown. Human input
 *  is literal text, markdown is agent speech (the house grammar); a caller
 *  whose rows are ALL human — the user↔user DM — passes `literal` for both
 *  sides, and the execution detail passes it for the user's own turns. Without
 *  it `**bold**` renders bold here but literally on the desktop user rows, and
 *  a `> quote` picks up `.md-quote`'s secondary gray inside the white-text
 *  accent bubble (`renderMarkdown` declares no color of its own, so the quote
 *  rule is the whole of the drift). */
export function Bubble({ msg, literal = false }: {
  msg: ChatMessage
  literal?: boolean
}) {
  const tool = (msg.payload ?? {}) as ToolPayload
  if (tool.type === 'tool_call') return <ToolRow msg={msg} name={tool.name ?? 'tool'} />
  const self = msg.role === 'user'
  // An agent-origin intent turn (design 27 §5.4.5): `content` is the machine
  // envelope the model reads — `[intent:from:action] {params}` plus the reply
  // coordinates — and `display` is the same turn written for a person. `literal`
  // does NOT apply: the execution detail passes it for the user's own turns, but
  // these words are an agent's, whatever the row's role says. The envelope stays
  // one tap away because it is the only text carrying the coordinates.
  const display = msg.display
  if (display) {
    return (
      <div className={`bubble${self ? ' bubble-self' : ' bubble-peer'}`}>
        <div className="bubble-text">
          {/* `body` empty is a shape the producer may write (a payload with no
              words); the summary is then the only human text there is. */}
          {renderMarkdown(display.body || display.summary)}
          {display.truncated ? (
            <span className="chat-run-note">{tr('正文已截断，完整内容见原始信封')}</span>
          ) : null}
          {msg.content ? (
            <details className="chat-run-raw">
              <summary>{tr('原始信封（机器格式）')}</summary>
              <pre>{msg.content}</pre>
            </details>
          ) : null}
        </div>
      </div>
    )
  }
  // An attachment-only turn is a row of tiles, not an empty pill: the bubble
  // appears when there are words (Desktop's layout, `MessageAttachments`).
  if (!msg.content) return null
  return (
    <div className={`bubble${self ? ' bubble-self' : ' bubble-peer'}`}>
      <div className={`bubble-text${literal ? ' bubble-raw' : ''}`}>
        {literal ? msg.content : renderMarkdown(msg.content)}
      </div>
    </div>
  )
}

/** Collapsed tool call: one line, arguments behind a tap. */
function ToolRow({ msg, name }: { msg: ChatMessage; name: string }) {
  const [open, setOpen] = useState(false)
  return (
    <button type="button" className="tool-row" onClick={() => setOpen((v) => !v)} aria-expanded={open}>
      <span className="tool-row-icon" aria-hidden>⚙</span>
      <span className="tool-row-name">{tr('调用 {{name}}', { name })}</span>
      <span className="tool-row-caret">{open ? tr('收起') : tr('详情')}</span>
      {open && msg.content ? <span className="tool-row-body">{msg.content.slice(0, 2000)}</span> : null}
    </button>
  )
}
