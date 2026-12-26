/**
 * The board's paged feed (pmStore): 30 rows per page, the next page pulled by
 * scrolling to the bottom.
 *
 * The failure this guards is the one the feed was written for: a project with
 * hundreds of tasks answering with ONE full list. The store must ask for a
 * page, keep asking from the right offset, and stop when the server runs out.
 */

import { beforeEach, describe, expect, it } from 'vitest'
import { vi } from 'vitest'

const { page, counts } = vi.hoisted(() => ({ page: vi.fn(), counts: vi.fn() }))

vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>()
  return { ...actual, fetchTaskPage: page, fetchProjectCounts: counts }
})

import { usePmStore } from '../stores/pmStore'
import { TASK_PAGE_SIZE, type PmTask } from '../lib/api'

function task(id: string): PmTask {
  return { id, project_id: 'p-1', title: id, status: 'pending', depth: 0 } as PmTask
}
const many = (n: number, from = 0) => Array.from({ length: n }, (_, i) => task(`t-${from + i}`))
/** 服务端信封（`ListPage`）：`has_more` 由服务端说了算，不再靠"这页是不是刚好 30 条"。 */
const envelope = (items: PmTask[], hasMore = false) => ({
  items,
  total: items.length,
  offset: 0,
  limit: TASK_PAGE_SIZE,
  returned: items.length,
  has_more: hasMore,
})

beforeEach(() => {
  page.mockReset()
  counts.mockReset().mockResolvedValue([{ project_id: 'p-1', total: 61, submitted: 0, by_status: { pending: 61 } }])
  usePmStore.setState({
    tasksByProject: {},
    countsByProject: {},
    activeProjectId: null,
    loadingProject: false,
    loadingMore: false,
    error: null,
  })
})

describe('paged task feed', () => {
  it('opens on page one of the requested status, not the whole project', async () => {
    page.mockResolvedValue(envelope(many(TASK_PAGE_SIZE), true))
    await usePmStore.getState().openProject('p-1', 'pending')

    expect(page).toHaveBeenCalledWith('p-1', { status: 'pending', offset: 0 })
    const feed = usePmStore.getState().tasksByProject['p-1|pending']!
    expect(feed.items).toHaveLength(TASK_PAGE_SIZE)
    expect(feed.hasMore).toBe(true)
  })

  it('loadMore continues from the rows already held and appends', async () => {
    page
      .mockResolvedValueOnce(envelope(many(TASK_PAGE_SIZE), true))
      .mockResolvedValueOnce(envelope(many(10, TASK_PAGE_SIZE), false))
    await usePmStore.getState().openProject('p-1', 'pending')
    await usePmStore.getState().loadMore('p-1', 'pending')

    expect(page).toHaveBeenLastCalledWith('p-1', { status: 'pending', offset: TASK_PAGE_SIZE })
    const feed = usePmStore.getState().tasksByProject['p-1|pending']!
    expect(feed.items).toHaveLength(TASK_PAGE_SIZE + 10)
    expect(feed.items.at(-1)!.id).toBe(`t-${TASK_PAGE_SIZE + 9}`)
    // 服务端说没有下一页了：不再发请求（`has_more` 取代了"短页 = 到底"的猜测）。
    expect(feed.hasMore).toBe(false)

    await usePmStore.getState().loadMore('p-1', 'pending')
    expect(page).toHaveBeenCalledTimes(2)
  })

  it('the 全部 tab asks without a status filter and keeps its own page', async () => {
    page.mockResolvedValue(envelope(many(TASK_PAGE_SIZE), true))
    await usePmStore.getState().openProject('p-1', 'all')

    expect(page).toHaveBeenCalledWith('p-1', { status: undefined, offset: 0 })
    expect(Object.keys(usePmStore.getState().tasksByProject)).toEqual(['p-1|all'])
  })

  it('tab counts come from /projects/counts, not from the loaded rows', async () => {
    page.mockResolvedValue(envelope(many(TASK_PAGE_SIZE), true))
    await usePmStore.getState().openProject('p-1', 'pending')
    await Promise.resolve()

    expect(usePmStore.getState().countsByProject['p-1']).toEqual({ pending: 61, all: 61 })
  })
})
