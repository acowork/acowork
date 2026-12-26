/**
 * Docs tab root (§10): the directory tree, plus the review queue as its own
 * entry row.
 *
 * The tree is lazily expanded — `GET /tree?dir_id=` returns one level, so a
 * directory's children are fetched the first time it opens. The prototype's
 * fully-expanded tree is a fixture convenience; on the real service an
 * eager expansion would be one request per directory on every tab switch.
 *
 * Creating and editing documents stay on Desktop (v1 is read-only here), so
 * the nav right button is the review queue rather than a plus that would
 * only be able to say "not on mobile".
 */

import { t as tr } from '../../i18n'
import { useEffect, useState } from 'react'
import { FileText } from 'lucide-react'
import { useNavStore } from '../../stores/navStore'
import { flatten, useDocStore } from '../../stores/docStore'
import { ListRow, Banner } from '../../components/ui'
import { DocTreeRows } from '../../components/DocTreeRows'

export function DocListScreen() {
  const levels = useDocStore((s) => s.levels)
  const open = useDocStore((s) => s.open)
  const loadingDirs = useDocStore((s) => s.loadingDirs)
  const rootLoading = useDocStore((s) => s.rootLoading)
  const error = useDocStore((s) => s.error)
  const hits = useDocStore((s) => s.hits)
  const searching = useDocStore((s) => s.searching)
  const pending = useDocStore((s) => s.requests)
  const refresh = useDocStore((s) => s.refresh)
  const toggle = useDocStore((s) => s.toggle)
  const runSearch = useDocStore((s) => s.runSearch)
  const clearSearch = useDocStore((s) => s.clearSearch)
  const openDoc = useDocStore((s) => s.openDoc)
  const refreshRequests = useDocStore((s) => s.refreshRequests)
  const push = useNavStore((s) => s.push)

  const [text, setText] = useState('')

  useEffect(() => {
    void refresh()
    // The badge is the queue's only presence on this screen, so it is
    // counted here rather than requiring a visit to the queue itself.
    void refreshRequests()
  }, [refresh, refreshRequests])

  // Debounced so typing a name does not fire a search per keystroke.
  useEffect(() => {
    const t = window.setTimeout(() => void runSearch(text), 250)
    return () => window.clearTimeout(t)
  }, [text, runSearch])

  const rows = flatten(levels, open, loadingDirs)
  const goDoc = (docId: string) => {
    void openDoc(docId)
    push('docs/read')
  }

  return (
    <div className="screen">
      {/* The same head as the chat and projects lists (`.navbar--search`) —
          the tab bar names the tab, the field says what to type. */}
      <header className="navbar navbar--search">
        <div className="search-bar">
          <input
            className="search-input"
            type="search"
            inputMode="search"
            placeholder={tr('搜索文档')}
            aria-label={tr('搜索文档')}
            value={text}
            onChange={(e) => {
              setText(e.target.value)
              void runSearch(e.target.value)
            }}
            onBlur={() => {
              if (!text.trim()) clearSearch()
            }}
          />
          {text ? (
            <button type="button" className="search-clear" aria-label={tr('清除搜索')} onClick={() => { setText(''); clearSearch() }}>
              {tr('清除')}
            </button>
          ) : null}
        </div>
      </header>

      {error ? (
        <div style={{ padding: '0 var(--space-4)' }}>
          <Banner tone="error">{error}</Banner>
        </div>
      ) : null}

      <div className="scroll scroll--tabbar">
        {hits === null ? (
          <ListRow
            arrow
            onClick={() => push('docs/review')}
            label={<span className="row-title">{tr('审阅队列')}</span>}
            hint={tr('Bot 提交的文档修改，需人工通过或驳回')}
            badge={pending?.length ?? 0}
          />
        ) : null}

        <div className="list-section-title">
          {hits === null ? tr('全部文档') : tr('搜索结果 · {{n}}', { n: hits.length })}
        </div>

        {hits !== null ? (
          hits.map((h) => (
            <ListRow
              key={h.doc_id}
              onClick={() => goDoc(h.doc_id)}
              label={
                <span className="row-title doc-tree-label">
                  <FileText size={15} className="doc-tree-icon doc-tree-icon-file" aria-hidden />
                  <span className="doc-tree-name">{h.name}</span>
                </span>
              }
              hint={h.path}
            />
          ))
        ) : searching && rows.length === 0 ? (
          <ListRow label={tr('载入中…')} />
        ) : (
          /* `emptyLabel` is suppressed while the root level is still in
           * flight: the `rootLoading` row below already says so, and two
           * different messages for one wait read as two problems. */
          <DocTreeRows
            rows={rows}
            onToggle={toggle}
            onOpenDoc={goDoc}
            emptyLabel={rootLoading ? undefined : tr('文档库为空')}
          />
        )}
        {rootLoading && rows.length === 0 && hits === null ? <ListRow label={tr('载入中…')} /> : null}
      </div>
    </div>
  )
}
