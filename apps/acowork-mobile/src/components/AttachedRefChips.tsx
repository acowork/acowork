/**
 * The composer's pending "Add to Chat" references (Desktop's
 * `AttachedContextChips`, mobile form).
 *
 * A chip is a PATH the agent reads with its own tools — not an uploaded file —
 * so it is labelled, removable, and it never becomes a bubble in the
 * transcript. The list is per Chat session (`chatSessionStore.attachedRefs`):
 * what you attached to one conversation must not surface in another.
 *
 * It renders above the composer, where the send button is, because the chips
 * are part of the message being written: a tray the reader has to scroll to
 * find is a tray nobody trusts.
 */

import { t as tr } from '../i18n'
import { FileText } from 'lucide-react'
import { useChatSessionStore } from '../stores/chatSessionStore'
import type { WorkspaceRef } from '../lib/attachedItems'

/** Stable empty list: a selector that returned a fresh `[]` on every render
 *  would re-render every composer on the screen. */
const EMPTY: WorkspaceRef[] = []

export function AttachedRefChips({ chatSessionId }: { chatSessionId: string }) {
  const refs = useChatSessionStore((s) => s.attachedRefs[chatSessionId] ?? EMPTY)
  const remove = useChatSessionStore((s) => s.removeAttachedRef)
  if (refs.length === 0) return null
  return (
    <div className="composer-chips">
      {refs.map((r) => (
        <span key={r.id} className="composer-chip">
          <FileText size={12} className="chat-ref-icon" aria-hidden />
          <span className="composer-chip-text">{r.name}</span>
          <button
            type="button"
            className="composer-chip-clear"
            onClick={() => remove(chatSessionId, r.id)}
            aria-label={tr('移除')}
          >
            ×
          </button>
        </span>
      ))}
    </div>
  )
}
