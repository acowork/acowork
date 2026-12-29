/**
 * The composer's Send/Stop button decision, as a pure function — the mobile
 * twin of Desktop's `components/chat/composerButton.ts`, and the same rule.
 *
 * One control, two meanings. While a turn is running the button still SENDS
 * when the composer holds a draft — the one-step send: the message is posted
 * with `interrupt` and the Runtime aborts the turn that was running when it
 * arrived. Only a running turn with an EMPTY composer means "stop".
 *
 * Two things this exists to keep true: the icon, the click handler, the
 * tooltip and the aria-label must never disagree (they all read this answer),
 * and STOP is never disabled by a busy control (it is the only way out of a
 * running turn), while SEND is.
 */

import { t as tr } from '../i18n'

export type ComposerButtonMode = 'send' | 'stop'

export interface ComposerButtonInput {
  /** A turn is really running on this surface — Desktop's
   *  `isProcessing(sessionStatus)`. NOT the POST this device has in flight:
   *  the draft is already gone by then, and Stop over it would halt the turn
   *  the human just started. */
  live: boolean
  /** The composer holds text or a resolved attachment. */
  hasDraft: boolean
  /** Sending is impossible right now — an attachment is still uploading, the
   *  POST this device already made is unanswered, there is no peer yet.
   *  SEND is gated on it; STOP never is. */
  blocked: boolean
  /** A shared session the human may only read: neither send nor stop. */
  readOnly?: boolean
}

export interface ComposerButtonState {
  mode: ComposerButtonMode
  disabled: boolean
  /** What the button says it does, in the reader's language. */
  label: string
  /** The tap. Both actions are the surface's, so both arrive as callbacks. */
  onPress: () => void
}

/** The three things the circle can say — always these three keys, so they
 *  default here instead of being spelled out at every call site. */
export type ComposerButtonLabels = { stop: string; send: string; sendNow: string }

export function composerButtonState(
  input: ComposerButtonInput,
  actions: { send: () => void; stop: () => void },
  labels: ComposerButtonLabels = {
    stop: tr('停止'),
    send: tr('发送'),
    sendNow: tr('发送并打断当前回答'),
  },
): ComposerButtonState {
  const mode: ComposerButtonMode = input.live && !input.hasDraft ? 'stop' : 'send'
  const disabled = input.readOnly === true || (mode === 'stop' ? false : input.blocked)
  const label = mode === 'stop' ? labels.stop : input.live ? labels.sendNow : labels.send
  return { mode, disabled, label, onPress: mode === 'stop' ? actions.stop : actions.send }
}
