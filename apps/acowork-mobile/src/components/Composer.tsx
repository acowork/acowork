/**
 * The composer row: `[leading] textarea [send/stop]`.
 *
 * One markup for all four chat screens (1:1 chat, group chat, user chat, the
 * execution transcript's composer) — they had four copies of it, and the
 * copies had already drifted: only three of them had a leading button, and
 * none of them could stop a running turn. Desktop's composer is the reference:
 * the same leading control, and ONE trailing circle whose meaning comes from
 * `composerButtonState` (Stop while a turn runs and the draft is empty,
 * Send otherwise).
 *
 * The row owns no state: the draft, the button answer and the leading control
 * are the screen's.
 */

import type { ReactNode, RefObject } from 'react'
import { Send, Square } from 'lucide-react'
import { t as tr } from '../i18n'
import type { ComposerButtonState } from '../lib/composerButton'

export interface ComposerProps {
  value: string
  placeholder: string
  /** The `+` picker (chat surfaces) or the settings cog (execute surface). */
  leading?: ReactNode
  /** Send-or-stop, from `composerButtonState` — icon, label and click in one. */
  button: ComposerButtonState
  /** The field takes no input (a surface with nothing to write to yet). */
  disabled?: boolean
  textareaRef?: RefObject<HTMLTextAreaElement | null>
  /** The caret rides along: the group composer reads it for `@` mentions. */
  onChange: (value: string, caret: number) => void
}

export function Composer({
  value,
  placeholder,
  leading,
  button,
  disabled,
  textareaRef,
  onChange,
}: ComposerProps) {
  return (
    <div className="composer">
      {leading}
      <textarea
        ref={textareaRef}
        className="composer-input"
        rows={1}
        placeholder={placeholder}
        aria-label={tr('消息输入框')}
        value={value}
        disabled={disabled}
        onChange={(e) =>
          onChange(e.target.value, e.target.selectionStart ?? e.target.value.length)
        }
      />
      <button
        type="button"
        className="composer-send"
        aria-label={button.label}
        title={button.label}
        disabled={button.disabled}
        onClick={button.onPress}
      >
        {button.mode === 'stop' ? (
          <Square className="composer-send-icon" fill="currentColor" aria-hidden />
        ) : (
          <Send className="composer-send-icon" aria-hidden />
        )}
      </button>
    </div>
  )
}
