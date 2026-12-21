/**
 * The PM task board's card rules — the four status columns, the human gate,
 * and where a task's execution session lives.
 *
 * These are the same predicates Desktop ships (`lib/pm-types.ts`,
 * `views/pm/TasksColumnFlow.tsx`, `lib/pmTaskExecSession.ts`), restated once
 * here for the mobile surfaces. The rule lives in one file per end and both
 * ends read it from there: the group's Tasks panel and the Projects board must
 * never disagree about whether a card is waiting on a human — a task that
 * offers 通过/驳回 on one surface and sits silent on the other is a bug the
 * reader takes as lost work.
 *
 * Pure data: no fetch, no navigation. The caller that has the transcript pages
 * and the router wires them to `taskExecSessionIn`.
 */

import { t as tr } from '../i18n'
import type { PmTask, PmTaskStatus } from './api'
import type { ChatMessageRow } from './types'
import { PM_STATUS_LABEL } from './pmLabels'

/**
 * The board's columns, in board order. `rejected` / `cancelled` are not
 * columns (ADR-125: a dead card leaves the board rather than stacking a fifth
 * pile), so a task in one of them is deliberately absent from the output.
 */
export const BOARD_STATUSES: readonly PmTaskStatus[] = [
  'pending',
  'in_progress',
  'submitted',
  'done',
]

/** The client mirror of the service's creation gate (ADR-125 D6). */
export function isAwaitingApprovalToStart(
  task: Pick<PmTask, 'status' | 'review_status'>,
): boolean {
  return task.status === 'pending' && task.review_status === 'pending'
}

/**
 * Does this card show the review strip? Two gates, disambiguated by `status`:
 * `submitted` = the agent delivered and waits for acceptance; `pending` +
 * `review_status=pending` = an agent-created task waits for a human to let it
 * start. Never inline this predicate — a surface that re-derives it drifts.
 */
export function needsHumanReview(task: Pick<PmTask, 'status' | 'review_status'>): boolean {
  if (task.status === 'submitted') return true
  return isAwaitingApprovalToStart(task)
}

/** Is there a process to look at behind this task? `pending` has not run,
 *  `rejected` / `cancelled` stopped before delivering — on those three the
 *  「查看执行」 entry must not appear at all. */
export function canViewExec(task: Pick<PmTask, 'status'>): boolean {
  return task.status === 'in_progress' || task.status === 'submitted' || task.status === 'done'
}

/** The container a task's rounds live in: a project task names its project, a
 *  workflow task its workflow (the workflow group's chat is keyed by `w-…`). */
export function taskContainerId(task: PmTask): string {
  return task.project_id || task.workflow_id || ''
}

export interface TaskColumn {
  status: PmTaskStatus
  label: string
  /** Card count — what a reader counts under the header. */
  count: number
  /** The cards themselves: root tasks only, newest activity first. Children
   *  belong to their parent's card (the detail screen shows the subtree). */
  tasks: PmTask[]
  /** Column holds a card that waits on a human → open by default. */
  needsReview: boolean
}

/** Group a container's tasks into the four board columns. */
export function boardColumns(tasks: readonly PmTask[]): TaskColumn[] {
  return BOARD_STATUSES.map((status) => {
    const inColumn = tasks.filter((t) => t.status === status)
    const cards = inColumn
      .filter((t) => !t.parent_id)
      .sort((a, b) => (a.updated_at < b.updated_at ? 1 : -1))
    return {
      status,
      label: tr(PM_STATUS_LABEL[status]),
      count: cards.length,
      tasks: cards,
      needsReview: inColumn.some(needsHumanReview),
    }
  })
}

/**
 * A column's default open state, honouring the human's override: an explicit
 * pin always wins; otherwise a column with work waiting on a human opens and
 * every other one starts collapsed (Desktop's `TasksColumnFlow` rule).
 */
export function columnCollapsed(
  column: TaskColumn,
  pins: Partial<Record<PmTaskStatus, boolean>>,
): boolean {
  const pinned = pins[column.status]
  if (pinned !== undefined) return pinned
  return !column.needsReview
}

/** What 「查看执行」 needs to jump: the agent that ran it and the session. */
export interface TaskExecTarget {
  agentInstanceId: string
  execSessionId: string
}

/**
 * The newest execution session for `taskId` inside one transcript page.
 *
 * A task record carries no session id — PM only says who it assigned the work
 * to. The cross-domain coordinate is in the GROUP CHAT: every round leaves an
 * `execution_round` reference row with the `{task_id, agent_instance_id,
 * agent_session_id}` triple (ADR-106 D3/D15), so the resolution is a scan over
 * those rows. Rows are seq-ascending, so scanning from the tail returns the
 * latest run when a task was resumed several times; a row missing either half
 * of the address names no session and is skipped rather than half-resolved.
 */
export function taskExecSessionIn(
  rows: readonly ChatMessageRow[],
  taskId: string,
): TaskExecTarget | null {
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i]
    if (row?.kind !== 'execution_round') continue
    if (row.meta?.task_id !== taskId) continue
    const agentInstanceId = row.meta.agent_instance_id?.trim() ?? ''
    const execSessionId = row.meta.agent_session_id?.trim() ?? ''
    if (agentInstanceId && execSessionId) return { agentInstanceId, execSessionId }
  }
  return null
}

/** How far back 「查看执行」 is willing to page (Desktop's ceiling: 5 × 200). */
export const EXEC_SCAN_PAGES = 5
export const EXEC_SCAN_PAGE = 200

/**
 * Walk the transcript back page by page until the task's round turns up.
 *
 * The caller supplies `readPage` (offset → rows) instead of this file importing
 * the transport: the rule stays pure and testable, and every surface that owns
 * a transcript — the group panel, the Projects board — can hand in its own
 * paging without this layer knowing which host it runs in.
 *
 * ponytail ceiling, same as Desktop: a task dispatched older than the last
 * `EXEC_SCAN_PAGES × EXEC_SCAN_PAGE` rows resolves to `null` (the button then
 * says 未找到执行会话). Raising it needs a server-side index by `task_id`, not a
 * bigger loop here.
 */
export async function findTaskExec(
  readPage: (offset: number) => Promise<readonly ChatMessageRow[]>,
  taskId: string,
): Promise<TaskExecTarget | null> {
  for (let page = 0; page < EXEC_SCAN_PAGES; page++) {
    const rows = await readPage(page * EXEC_SCAN_PAGE)
    const hit = taskExecSessionIn(rows, taskId)
    if (hit) return hit
    // A short page means the oldest row is already in hand — no earlier page.
    if (rows.length < EXEC_SCAN_PAGE) return null
  }
  return null
}
