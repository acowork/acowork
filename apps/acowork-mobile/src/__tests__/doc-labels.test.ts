/**
 * The doc tree's name policy (mirrors Desktop's `dirLabel` contract test).
 *
 * The tree segment is data — an ASCII constant or an id — and the label is
 * presentation. Pinned here: a project / workflow directory never prints its
 * id when a title exists, a platform container prints the container word
 * regardless of what the server cached, and an unlabelled dir falls back to
 * the segment instead of blanking out.
 */
import { describe, expect, it } from 'vitest'
import { DOC_CONTAINER_LABEL, docDirLabel } from '../lib/docLabels'
import { flatten } from '../stores/docStore'
import type { DirMeta } from '../lib/api'

const dir = (over: Partial<DirMeta> & Pick<DirMeta, 'dir_id' | 'name'>): DirMeta => ({
  updated_at: '2026-12-01T00:00:00Z',
  deleted: false,
  ...over,
})

describe('docDirLabel', () => {
  it('names a platform container by role, not by segment', () => {
    expect(docDirLabel({ name: 'Projects', dir_kind: 'project_docs' })).toBe('项目文档')
    expect(docDirLabel({ name: 'Workflows', dir_kind: 'workflow_docs' })).toBe('工作流文档')
    expect(docDirLabel({ name: 'Documents', dir_kind: 'user_docs' })).toBe('用户文档')
    expect(docDirLabel({ name: 'Favorites', dir_kind: 'user_favorites' })).toBe('收藏夹')
  })

  it('prefers the pushed title over the id for a project / workflow dir', () => {
    expect(docDirLabel({ name: 'p-1a2b', dir_kind: 'standard', display_name: '支付重构' })).toBe('支付重构')
    expect(docDirLabel({ name: 'w-9f8e', display_name: '周报流水线' })).toBe('周报流水线')
  })

  it('falls back to the segment when nothing names it — and never renames a home dir', () => {
    expect(docDirLabel({ name: 'p-1a2b' })).toBe('p-1a2b')
    // `Documents/<account>` is somebody else's library: the account name wins,
    // and it must not collapse into 「我的文档」.
    expect(docDirLabel({ name: 'u-alice', dir_kind: 'user_home', display_name: 'Alice' })).toBe('Alice')
    expect(docDirLabel({ name: 'u-alice', dir_kind: 'user_home' })).toBe('u-alice')
  })

  it('resolves the container word through i18n at render time', () => {
    const en = (k: string) => (k === '项目文档' ? 'Project documents' : k)
    expect(docDirLabel({ name: 'Projects', dir_kind: 'project_docs' }, en)).toBe('Project documents')
    expect(Object.keys(DOC_CONTAINER_LABEL).sort()).toEqual(
      ['project_docs', 'user_docs', 'user_favorites', 'workflow_docs'],
    )
  })
})

describe('flatten carries the label inputs', () => {
  it('passes kind / display_name through to the row', () => {
    const rows = flatten(
      { '': { files: [], dirs: [dir({ dir_id: 'd-1', name: 'p-1a2b', display_name: '支付重构', kind: 'standard' })] } },
      new Set(),
    )
    expect(rows[0]).toMatchObject({ dir_kind: 'standard', display_name: '支付重构' })
    expect(docDirLabel(rows[0]!)).toBe('支付重构')
  })

  it('builds a document path from the walk, never from a display name', () => {
    // The label is presentation; the path an "Add to Chat" reference carries is
    // the segment chain, because that is what `doc_refs` and `doc_read` use.
    const rows = flatten(
      {
        '': { files: [], dirs: [dir({ dir_id: 'd-proj', name: 'Projects' })] },
        'd-proj': {
          files: [],
          dirs: [dir({ dir_id: 'd-1', name: 'p-1a2b', display_name: '支付重构' })],
        },
        'd-1': {
          dirs: [],
          files: [{ doc_id: 'doc-1', name: '设计.md', version: 1, created_at: '2026-12-01T00:00:00Z', updated_at: '2026-12-01T00:00:00Z', deleted: false }],
        },
      },
      new Set(['d-proj', 'd-1']),
    )
    const doc = rows.find((r) => r.kind === 'doc')
    expect(doc?.kind === 'doc' && doc.path).toBe('Projects/p-1a2b/设计.md')
  })
})
