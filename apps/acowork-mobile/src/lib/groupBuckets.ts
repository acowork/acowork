/**
 * The inbox's three group buckets — the mobile twin of Desktop's
 * `splitGroupsByKind` (`stores/projectGroupStore.ts`, design 27 §4.4).
 *
 * A workflow's chat is NOT a session kind of its own: PM provisions it through
 * the same `project_group` intent, so the session's `project_id` is the
 * container id and only its prefix tells the two apart — `w-…` workflow,
 * `p-…` project. A `user_group` is the third bucket (自建群).
 *
 * One mixed "群聊" section was fine with two groups and unreadable with six:
 * the reader had to open a row to know whether it was a project channel or a
 * workflow's. The two clients must not disagree about which group is which,
 * so the rule lives here — pure, and the only place that reads the prefix.
 */

import type { ChatSessionInfo } from './types'

/** `chat` = 自建群 (`user_group`), `project` = 项目群, `workflow` = 工作流群. */
export type GroupBucket = 'chat' | 'project' | 'workflow'

/** `w-…` = a workflow's group chat; the container id IS the workflow id. */
export function isWorkflowGroupId(containerId?: string | null): boolean {
  return !!containerId?.startsWith('w-')
}

/** Which bucket one group belongs to. Anything that is not a `user_group` is a
 *  `project_group`; the container id then splits project from workflow. */
export function groupBucketOf(g: Pick<ChatSessionInfo, 'kind' | 'project_id'>): GroupBucket {
  if (g.kind === 'user_group') return 'chat'
  return isWorkflowGroupId(g.project_id) ? 'workflow' : 'project'
}

/** Split a (already recency-sorted) group list into the three buckets without
 *  reordering any of them — the inbox renders one section per bucket, so a
 *  sort here would leak into the sections' own order. */
export function splitGroupsByKind(groups: ChatSessionInfo[]): Record<GroupBucket, ChatSessionInfo[]> {
  const out: Record<GroupBucket, ChatSessionInfo[]> = { chat: [], project: [], workflow: [] }
  for (const g of groups) out[groupBucketOf(g)].push(g)
  return out
}
