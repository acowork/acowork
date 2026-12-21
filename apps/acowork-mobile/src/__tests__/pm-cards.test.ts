/**
 * The board's card rules, tested as data.
 *
 * These predicates are the contract between the two ends: Desktop's kanban and
 * mobile's panel must answer "is a human being asked?" and "is there a run to
 * look at?" identically, and the exec-session scan is the only way either end
 * turns a task into a session address. Pinning them here is cheaper than
 * pinning them twice in two component trees.
 */
import { describe, expect, it, vi } from 'vitest'
import {
  boardColumns,
  canViewExec,
  columnCollapsed,
  findTaskExec,
  isAwaitingApprovalToStart,
  needsHumanReview,
  taskContainerId,
  taskExecSessionIn,
} from '../lib/pmCards'
import type { PmTask } from '../lib/api'
import type { ChatMessageRow } from '../lib/types'

const task = (over: Partial<PmTask>): PmTask =>
  ({
    id: 't-1',
    project_id: 'p-1',
    title: '任务',
    status: 'pending',
    review_status: 'not_required',
    priority: 'normal',
    created_by: 'u1',
    created_at: '2026-12-01T00:00:00Z',
    updated_at: '2026-12-01T00:00:00Z',
    depth: 0,
    ...over,
  }) as PmTask

const round = (meta: Partial<ChatMessageRow['meta']>): ChatMessageRow =>
  ({ seq: 1, ts: 1, from: 'ag-1', kind: 'execution_round', body: '', to: 'ag-1', meta } as ChatMessageRow)

describe('the human gate', () => {
  it('is the two ADR-125 points, and nothing else', () => {
    expect(needsHumanReview(task({ status: 'submitted' }))).toBe(true)
    expect(needsHumanReview(task({ status: 'pending', review_status: 'pending' }))).toBe(true)
    expect(isAwaitingApprovalToStart(task({ status: 'pending', review_status: 'pending' }))).toBe(true)
    // An approved-but-unclaimed task is the scanner's business, not a human's.
    expect(needsHumanReview(task({ status: 'pending', review_status: 'approved' }))).toBe(false)
    expect(needsHumanReview(task({ status: 'in_progress' }))).toBe(false)
    expect(needsHumanReview(task({ status: 'done' }))).toBe(false)
    expect(needsHumanReview(task({ status: 'cancelled', review_status: 'pending' }))).toBe(false)
  })
})

describe('canViewExec', () => {
  it('names the three states that have a process behind them', () => {
    expect(canViewExec(task({ status: 'in_progress' }))).toBe(true)
    expect(canViewExec(task({ status: 'submitted' }))).toBe(true)
    expect(canViewExec(task({ status: 'done' }))).toBe(true)
    expect(canViewExec(task({ status: 'pending' }))).toBe(false)
    expect(canViewExec(task({ status: 'rejected' }))).toBe(false)
  })
})

describe('boardColumns', () => {
  it('keeps the board order, counts root cards and hides dead ones', () => {
    const cols = boardColumns([
      task({ id: 'a', status: 'pending', review_status: 'pending', updated_at: '2026-12-01T00:00:00Z' }),
      task({ id: 'b', status: 'in_progress', updated_at: '2026-12-03T00:00:00Z' }),
      task({ id: 'c', status: 'cancelled' }),
      task({ id: 'd', status: 'in_progress', parent_id: 'b', updated_at: '2026-12-04T00:00:00Z' }),
      task({ id: 'e', status: 'done', updated_at: '2026-12-02T00:00:00Z' }),
    ])
    expect(cols.map((c) => c.status)).toEqual(['pending', 'in_progress', 'submitted', 'done'])
    expect(cols.map((c) => c.count)).toEqual([1, 1, 0, 1])
    // The child belongs to its parent's card, not to the column.
    expect(cols.find((c) => c.status === 'in_progress')!.tasks.map((t) => t.id)).toEqual(['b'])
    expect(cols.map((c) => c.needsReview)).toEqual([true, false, false, false])
  })

  it('marks a column open when a child is the one waiting', () => {
    const cols = boardColumns([
      task({ id: 'p', status: 'in_progress' }),
      task({ id: 'q', status: 'submitted', parent_id: 'p' }),
    ])
    const submitted = cols.find((c) => c.status === 'submitted')!
    expect(submitted.count).toBe(0)
    expect(submitted.needsReview).toBe(true)
  })
})

describe('columnCollapsed', () => {
  const col = boardColumns([task({ status: 'submitted' })]).find((c) => c.status === 'submitted')!
  const other = boardColumns([task({ status: 'done' })]).find((c) => c.status === 'done')!

  it('opens what waits on a human, closes the rest, and obeys a pin', () => {
    expect(columnCollapsed(col, {})).toBe(false)
    expect(columnCollapsed(other, {})).toBe(true)
    // A pin is the human's answer to the default — including "keep this shut".
    expect(columnCollapsed(col, { submitted: true })).toBe(true)
    expect(columnCollapsed(other, { done: false })).toBe(false)
  })
})

describe('taskContainerId', () => {
  it('falls back to the workflow when a task has no project', () => {
    expect(taskContainerId(task({ project_id: 'p-1', workflow_id: 'w-1' }))).toBe('p-1')
    expect(taskContainerId(task({ project_id: '', workflow_id: 'w-1' }))).toBe('w-1')
  })
})

describe('taskExecSessionIn', () => {
  it('takes the newest round of the task and ignores the rest', () => {
    const rows = [
      round({ task_id: 't-1', agent_instance_id: 'ag-1', agent_session_id: 'es-old' }),
      { ...round({ task_id: 't-2', agent_instance_id: 'ag-9', agent_session_id: 'es-x' }), seq: 2 },
      round({ task_id: 't-1', agent_instance_id: 'ag-1', agent_session_id: 'es-new' }),
    ]
    expect(taskExecSessionIn(rows, 't-1')).toEqual({ agentInstanceId: 'ag-1', execSessionId: 'es-new' })
    expect(taskExecSessionIn(rows, 't-3')).toBeNull()
  })

  it('skips a row whose address is incomplete', () => {
    expect(taskExecSessionIn([round({ task_id: 't-1', agent_instance_id: 'ag-1' })], 't-1')).toBeNull()
    expect(
      taskExecSessionIn(
        [{ ...round({ task_id: 't-1', agent_instance_id: 'ag-1', agent_session_id: 'es-1' }), kind: 'user_message' }],
        't-1',
      ),
    ).toBeNull()
  })
})

describe('findTaskExec', () => {
  /** A full page is the only thing that says "there are older rows". */
  const filler = (n: number) =>
    Array.from({ length: n }, (_, i) => round({ task_id: `other-${i}` }))

  it('walks back until the page that has the round', async () => {
    const readPage = vi.fn(async (offset: number) =>
      offset === 0
        ? filler(200)
        : [round({ task_id: 't-1', agent_instance_id: 'ag-1', agent_session_id: 'es-1' })],
    )
    await expect(findTaskExec(readPage, 't-1')).resolves.toEqual({
      agentInstanceId: 'ag-1',
      execSessionId: 'es-1',
    })
    expect(readPage).toHaveBeenNthCalledWith(2, 200)
  })

  it('stops at a short page — there is nothing older to read', async () => {
    const readPage = vi.fn(async () => [])
    await expect(findTaskExec(readPage, 't-1')).resolves.toBeNull()
    expect(readPage).toHaveBeenCalledTimes(1)
  })

  it('caps the walk at five pages', async () => {
    const full = Array.from({ length: 200 }, (_, i) => round({ task_id: `t-${i}` }))
    const readPage = vi.fn(async () => full)
    await expect(findTaskExec(readPage, 't-1')).resolves.toBeNull()
    expect(readPage).toHaveBeenCalledTimes(5)
  })
})
