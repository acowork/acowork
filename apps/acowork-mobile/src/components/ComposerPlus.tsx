/**
 * The composer's `+` button and the chips it produces (Desktop's paperclip,
 * mobile form).
 *
 * The button opens the same bottom sheet the rest of this app's menus use;
 * each entry drives a hidden `<input type=file>` — `capture` is what makes the
 * second one open the camera. Nothing here uploads: the screen owns the
 * session's upload route (a group posts to the chat session, a 1:1 thread to
 * the users channel), this owns the gesture and the pending list's look.
 *
 * A chip is the honest state of one file: 上传中 until the service answers
 * with an id, then removable-or-sendable. A failed upload stays visible as an
 * error chip rather than vanishing — a message that quietly lost its
 * attachment is the failure mode this shape exists to prevent.
 */

import { t as tr } from '../i18n'
import { useRef, useState, type ReactNode } from 'react'
import { Camera, FileUp, Plus } from 'lucide-react'
import { ListRow, Sheet } from './ui'
import { PLUS_OPTIONS, formatUploadSize, plusInputAttrs, uploadProgressLabel, uploadProgressPct, type PendingUpload, type PlusSource } from '../lib/composerPlus'

const PLUS_ICON: Record<PlusSource, ReactNode> = {
  file: <FileUp size={20} aria-hidden />,
  camera: <Camera size={20} aria-hidden />,
}

export function ComposerPlus({ disabled, onPick, label }: {
  disabled?: boolean
  onPick: (files: File[], source: PlusSource) => void
  /** What the button is for, in the reader's language (提及成员 / 添加附件…). */
  label: string
}) {
  const [open, setOpen] = useState(false)
  const inputs = useRef<Record<PlusSource, HTMLInputElement | null>>({
    file: null,
    camera: null,
  })

  const pick = (source: PlusSource) => {
    setOpen(false)
    inputs.current[source]?.click()
  }

  return (
    <>
      {/* Two inputs, not one re-configured before click: changing `capture`
       *  and `accept` and clicking in the same task is what makes some
       *  WebViews hand back the wrong picker. */}
      {PLUS_OPTIONS.map(({ source }) => {
        const attrs = plusInputAttrs(source)
        return (
          <input
            key={source}
            ref={(el) => {
              inputs.current[source] = el
            }}
            type="file"
            accept={attrs.accept}
            capture={attrs.capture}
            multiple={source === 'file'}
            hidden
            onChange={(e) => {
              const files = Array.from(e.target.files ?? [])
              // Reset first: re-picking the same file must fire a change.
              e.target.value = ''
              if (files.length > 0) onPick(files, source)
            }}
          />
        )
      })}

      <button
        type="button"
        className="composer-address"
        aria-label={label}
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen(true)}
      >
        <Plus className="composer-send-icon" aria-hidden />
      </button>

      {open ? (
        <Sheet open onClose={() => setOpen(false)} title={tr('添加')}>
          {PLUS_OPTIONS.map(({ source, label: optionLabel }) => (
            <ListRow
              key={source}
              arrow
              icon={PLUS_ICON[source]}
              label={<span className="row-title">{tr(optionLabel)}</span>}
              onClick={() => pick(source)}
            />
          ))}
        </Sheet>
      ) : null}
    </>
  )
}

/** The pending list above the composer — same chip band the addressing chips
 *  already use, so one vocabulary covers "things this message carries". */
export function ComposerUploadChips({ items, onRemove }: {
  items: PendingUpload[]
  onRemove: (key: string) => void
}) {
  if (items.length === 0) return null
  return (
    <div className="composer-chips">
      {items.map((u) => (
        <span key={u.key} className="composer-chip">
          <span className="composer-chip-text">
            {u.name}
            {u.status === 'uploading'
              ? ` · ${uploadProgressLabel(u)}`
              : u.status === 'error'
                ? ` · ${tr('上传失败')}`
                : ` · ${formatUploadSize(u.size)}`}
          </span>
          {u.status === 'uploading' ? (
            <span className="chip-progress" aria-hidden>
              <span
                className="chip-progress-fill"
                style={{ width: `${uploadProgressPct(u)}%` }}
              />
            </span>
          ) : null}
          <button
            type="button"
            className="composer-chip-clear"
            onClick={() => onRemove(u.key)}
            aria-label={tr('移除')}
          >
            ×
          </button>
        </span>
      ))}
    </div>
  )
}
