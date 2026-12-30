/**
 * The task detail screen's two human gates, and the caption/card structure.
 *
 * Contract:
 *   1. a `submitted` task offers 通过 / 驳回 whatever `review_status` says —
 *      acceptance is decided by `status`, and rows written before the 2026-12
 *      ADR-125 revision sit in the backlog with `not_required`;
 *   2. an agent-created `pending` task (approval to start) offers them too,
 *      next to 认领;
 *   3. a task that waits on nobody offers neither;
 *   4. a caption never lives inside the card it names — `.list-section-title`
 *      paints on the page, so nesting it cuts a page-coloured band into the
 *      card face and the title stops reading as part of the card.
 *
 * Both gates come from `pmCards.needsHumanReview`; this test is what stops a
 * surface from re-deriving them off one field again.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { TaskDetailScreen } from '../screens/projects/TaskDetailScreen'
import { usePmStore } from '../stores/pmStore'
import { setAuthBridge, type PmTask } from '../lib/api'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root

function task(over: Partial<PmTask>): PmTask {
  return {
    id: 't-1',
    project_id: 'p-1',
    title: '测试任务',
    type: 'task',
    status: 'pending',
    review_status: 'not_required',
    priority: 'normal',
    created_by: 'u1',
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
    depth: 0,
    ...over,
  }
}

/** Paint one task and hand back the rendered host. The store write is inside
 *  `act` too: the screen subscribes to `activeTask`, so setting it outside the
 *  scope re-renders un-wrapped (and this helper runs several times per test). */
async function renderTask(over: Partial<PmTask>) {
  await act(async () => {
    usePmStore.setState({ activeTask: task(over), acting: false, error: null })
    root.render(<TaskDetailScreen />)
  })
  return host
}

const buttonNames = (container: Element) =>
  Array.from(container.querySelectorAll('button')).map((b) => b.textContent?.trim() ?? '')

const namesFor = async (over: Partial<PmTask>) => buttonNames(await renderTask(over))

beforeEach(() => {
  vi.resetModules()
  setAuthBridge({
    baseUrl: () => 'http://gw.test',
    accessToken: () => 'tok',
    refresh: async () => null,
    sessionExpired: () => {},
  })
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => ({
      ok: true,
      status: 200,
      json: async () => ({}),
      text: async () => '{}',
    })),
  )
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  vi.unstubAllGlobals()
})

describe('TaskDetailScreen — the review buttons follow the board predicate', () => {
  it('offers 通过/驳回 on a submitted task whose review_status is not_required', async () => {
    // The shape a pre-revision row has: delivered, in the backlog, field stale.
    const names = await namesFor({ status: 'submitted', review_status: 'not_required' })
    expect(names).toContain('通过')
    expect(names).toContain('驳回')
    expect(names).not.toContain('提交结果')
    expect(names).not.toContain('认领此任务')
  })

  it('offers them on a submitted task the current server marked pending', async () => {
    const names = await namesFor({ status: 'submitted', review_status: 'pending' })
    expect(names).toContain('通过')
    expect(names).toContain('驳回')
  })

  it('offers them next to 认领 while an agent-created task waits to be approved', async () => {
    const names = await namesFor({ status: 'pending', review_status: 'pending' })
    expect(names).toContain('认领此任务')
    expect(names).toContain('通过')
    expect(names).toContain('驳回')
  })

  it('offers neither when no human is needed: pending/not_required, in_progress, done', async () => {
    for (const over of [
      { status: 'pending' as const, review_status: 'not_required' as const },
      { status: 'in_progress' as const, review_status: 'not_required' as const },
      { status: 'done' as const, review_status: 'approved' as const },
    ]) {
      const names = await namesFor(over)
      expect(names).not.toContain('通过')
      expect(names).not.toContain('驳回')
    }
    expect(await namesFor({ status: 'in_progress' })).toContain('提交结果')
  })
})

describe('TaskDetailScreen — a caption names a card from outside it', () => {
  it('renders no .list-section-title inside a .list-section', async () => {
    const container = await renderTask({
      status: 'submitted',
      review_status: 'pending',
      description: '描述内容',
      result: { text: '提交内容' },
    })
    expect(container.querySelectorAll('.list-section .list-section-title')).toHaveLength(0)
    // …and the captions are still there, as the cards' siblings.
    const captions = Array.from(container.querySelectorAll('.list-section-title')).map(
      (n) => n.textContent?.trim(),
    )
    expect(captions).toEqual(expect.arrayContaining(['描述', '提交结果', '流转']))
  })
})
