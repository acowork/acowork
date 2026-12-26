/**
 * The doc library's row list — one level of the cached tree, rendered.
 *
 * Extracted from `DocListScreen` when the group chat's Docs panel needed the
 * same rows: two hand-copied renderers would drift on the things that took a
 * while to get right (a top-level directory wears the library row shape while
 * a sub-directory stays a compact indented tree line). The screen keeps its
 * header, search and review-queue entry; this owns how a row looks and what a
 * tap means.
 *
 * `rows` is the output of `docStore`'s pure `flatten()` — given the cache and
 * the open set, what appears at what indent. Keeping the view on that contract
 * is what lets both hosts stay dumb about tree geometry.
 */

import { t as tr } from '../i18n'
import { FileText, Folder, FolderOpen, MessageSquarePlus } from 'lucide-react'
import { ListRow, LIST_AVATAR_SIZE } from './ui'
import { LibraryAvatar } from './LibraryAvatar'
import { formatListTime } from '../lib/time'
import { docDirLabel } from '../lib/docLabels'
import type { FlatRow } from '../stores/docStore'

/** 16pt per level: enough to read the indent at 390pt wide without the
 *  deepest rows losing their whole tap target to padding. */
const INDENT = 16

export function DocTreeRows({ rows, onToggle, onOpenDoc, onAddToChat, emptyLabel }: {
  rows: FlatRow[]
  onToggle: (dirId: string) => void
  onOpenDoc: (docId: string) => void
  /** Hosts that sit beside a composer (the group chat's Docs panel) offer
   *  「加入对话」 on every document row; the standalone library page has no
   * 落点, so it passes nothing and the row stays a plain open target. */
  onAddToChat?: (row: Extract<FlatRow, { kind: 'doc' }>) => void
  /** Shown when the library has nothing to list (the empty state differs:
   *  the Docs tab says where to create one, a panel inside a group chat has
   *  no room for that sentence). */
  emptyLabel?: string
}) {
  if (rows.length === 0) {
    return emptyLabel ? <ListRow label={emptyLabel} hint={tr('在桌面端创建')} /> : null
  }
  /* One card for the whole tree. A per-row card would fight the indentation:
   * inside a library the structure IS the indent, so the rows stay lines of one
   * object and the object is the card (`--card-inset` / `--shadow-1` in
   * `app.css`). */
  return (
    <div className="list-section">
      {rows.map((r) =>
        r.kind === 'dir' ? (
          r.depth === 0 ? (
            /* A top-level directory IS a document library — the same unit
             * Desktop's `LibraryRow` renders. It therefore wears the
             * bots-list row shape (48px identity tile, name over a meta
             * line, expansion chevron in the trail), while the tree
             * underneath keeps its compact indented rows: a library is a
             * container you pick, a sub-directory is a line in a tree.
             *
             * The tile is a picture, not a glyph (`LibraryAvatar` wears
             * the same class as a project icon), and the meta line
             * carries what a phone can use: how many entries are
             * inside. */
            <ListRow
              key={r.key}
              onClick={() => onToggle(r.dir_id)}
              expand={r.open}
              avatarClass="list-row-avatar--entity"
              avatar={<LibraryAvatar icon={r.icon} size={LIST_AVATAR_SIZE} />}
              label={
                <span className="row-title">
                  <span className="doc-tree-name">{docDirLabel(r, tr)}</span>
                </span>
              }
              hint={r.loading ? tr('载入中…') : r.count === null ? tr('文档库') : tr('{{n}} 项', { n: r.count })}
            />
          ) : (
            <ListRow
              key={r.key}
              onClick={() => onToggle(r.dir_id)}
              label={
                <span className="row-title doc-tree-label" style={{ paddingLeft: r.depth * INDENT }}>
                  {r.open
                    ? <FolderOpen size={15} className="doc-tree-icon doc-tree-icon-dir" aria-hidden />
                    : <Folder size={15} className="doc-tree-icon doc-tree-icon-dir" aria-hidden />}
                  <span className="doc-tree-name">{docDirLabel(r, tr)}</span>
                </span>
              }
              hint={r.loading ? tr('载入中…') : undefined}
              value={r.count === null ? undefined : String(r.count)}
            />
          )
        ) : (
          /* The action is a SIBLING of the row, never inside it: a row is a
           * button, and a button cannot hold another one. */
          <div key={r.key} className={onAddToChat ? 'row-with-action' : undefined}>
            <ListRow
              onClick={() => onOpenDoc(r.doc_id)}
              label={
                <span className="row-title doc-tree-label" style={{ paddingLeft: r.depth * INDENT }}>
                  <FileText size={15} className="doc-tree-icon doc-tree-icon-file" aria-hidden />
                  <span className="doc-tree-name">{r.name}</span>
                </span>
              }
              value={formatListTime(Date.parse(r.updated_at))}
            />
            {onAddToChat ? (
              <button
                type="button"
                className="row-action"
                aria-label={tr('加入对话')}
                title={tr('加入对话')}
                onClick={() => onAddToChat(r)}
              >
                <MessageSquarePlus size={19} aria-hidden />
              </button>
            ) : null}
          </div>
        ),
      )}
    </div>
  )
}
