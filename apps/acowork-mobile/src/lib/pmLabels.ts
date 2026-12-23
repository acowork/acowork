/**
 * The PM status / priority vocabulary, in one place.
 *
 * The board, the group's Tasks panel and the group's Workflows panel all print
 * the same statuses. Three copies of the map would drift the first time one of
 * them learned a new one — and a task that reads 待审核 on the board and
 * `submitted` in the panel next to it is the kind of disagreement a reader
 * blames on the data.
 *
 * The labels are the Chinese source strings the i18n table keys on (`tr()`
 * resolves them at render time); `statusLabel` falls back to the raw wire
 * value so an unknown status is shown as-is rather than as an empty cell.
 */

import { t as tr } from '../i18n'
import type { PmTaskStatus } from './api'

/** Every wire status has a label — the map is keyed by the union, so a new
 *  status on the service is a compile error here, not a blank cell. */
export const PM_STATUS_LABEL: Record<PmTaskStatus, string> = {
  pending: '待处理',
  in_progress: '进行中',
  submitted: '待审核',
  done: '已完成',
  rejected: '已拒绝',
  cancelled: '已取消',
}

export const PM_PRIORITY_LABEL: Record<string, string> = {
  low: '低',
  normal: '普通',
  high: '高',
  urgent: '紧急',
}

/** Localised status label; a status the service invented prints itself. */
export function statusLabel(status: string): string {
  return tr(PM_STATUS_LABEL[status as PmTaskStatus] ?? status)
}

/**
 * A workflow node's status as the reader should see it.
 *
 * An auto-approving node's task stays `submitted` forever — the engine took
 * it, nobody is being asked. Printing 待审核 there sends the reader to look for
 * a decision that does not exist, so the step shows as done. Desktop's
 * `runTaskChip` applies the same rule; the two ends must not disagree about
 * whether a round is waiting.
 */
export function runStatusLabel(status: PmTaskStatus, approval?: 'auto' | 'human'): string {
  return status === 'submitted' && approval !== 'human' ? statusLabel('done') : statusLabel(status)
}

/** Localised priority label; an unknown priority prints itself. */
export function priorityLabel(priority: string): string {
  return tr(PM_PRIORITY_LABEL[priority] ?? priority)
}
