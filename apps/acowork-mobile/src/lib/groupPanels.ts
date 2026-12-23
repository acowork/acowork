/**
 * Which panels a group's action menu offers.
 *
 * Desktop gives each group kind a different set of right-panel tabs
 * (`GroupRightPanel`: setup | docs | tasks for a project group, setup | docs |
 * workflows for a workflow group, setup | docs for a user group). Mobile has no
 * side rail, so the same set becomes the entries of one menu sheet behind the
 * navbar action. The tab SET and its order are the thing that must not drift
 * between the two clients, so they live here as data, not as JSX.
 *
 * Order is Desktop's: 成员 (its `setup`) first, then 文档, then the kind's own
 * last page (任务 / 工作流). A group with no container id gets neither of the
 * last pair — there is nothing to scope them by, and an entry that opens an
 * empty panel is worse than no entry.
 */

import type { ChatSessionInfo } from './types'
import { groupBucketOf, isWorkflowGroupId } from './groupBuckets'

export type GroupPanelKind = 'members' | 'docs' | 'tasks' | 'workflow'

/** Chinese source strings the i18n table keys on; the screen wraps them in
 *  `tr()` at render. */
export const GROUP_PANEL_LABEL: Record<GroupPanelKind, string> = {
  members: '成员',
  docs: '文档',
  tasks: '任务',
  workflow: '工作流',
}

/** Panel entries for one group, in Desktop's tab order. */
export function groupPanelsFor(g: Pick<ChatSessionInfo, 'kind' | 'project_id'>): GroupPanelKind[] {
  const bucket = groupBucketOf(g)
  if (bucket === 'chat') return ['members', 'docs']
  if (!g.project_id) return ['members', 'docs']
  return ['members', 'docs', isWorkflowGroupId(g.project_id) ? 'workflow' : 'tasks']
}
