/**
 * The inbox's three group buckets and the panels each kind offers — the
 * mobile twin of Desktop's `splitGroupsByKind` / `GroupRightPanel` tab set.
 *
 * The bucket rule is a prefix on the CONTAINER id, not a session kind, so a
 * mis-read there puts a workflow under 项目群 and its tasks panel then says
 * "no project" forever. Pinned here so both clients agree.
 */
import { describe, expect, it } from 'vitest'
import { groupBucketOf, isWorkflowGroupId, splitGroupsByKind } from '../lib/groupBuckets'
import { groupPanelsFor } from '../lib/groupPanels'
import type { ChatSessionInfo } from '../lib/types'

function g(session_id: string, kind: string, project_id?: string): ChatSessionInfo {
  return { session_id, kind, title: session_id, project_id, created_at: 0, last_active_at: 0, message_count: 0 }
}

describe('group buckets', () => {
  it('reads the bucket off kind first, then the container prefix', () => {
    expect(groupBucketOf(g('a', 'user_group'))).toBe('chat')
    expect(groupBucketOf(g('b', 'project_group', 'p-1'))).toBe('project')
    expect(groupBucketOf(g('c', 'project_group', 'w-1'))).toBe('workflow')
    // A user_group carrying a project_id stays a chat group: the kind wins.
    expect(groupBucketOf(g('d', 'user_group', 'w-9'))).toBe('chat')
  })

  it('isWorkflowGroupId is the w- prefix and nothing else', () => {
    expect(isWorkflowGroupId('w-abc')).toBe(true)
    expect(isWorkflowGroupId('p-abc')).toBe(false)
    expect(isWorkflowGroupId(undefined)).toBe(false)
    expect(isWorkflowGroupId('')).toBe(false)
  })

  it('splitGroupsByKind keeps each bucket in its input order', () => {
    const out = splitGroupsByKind([
      g('p2', 'project_group', 'p-2'),
      g('w1', 'project_group', 'w-1'),
      g('c1', 'user_group'),
      g('p1', 'project_group', 'p-1'),
      g('w2', 'project_group', 'w-2'),
    ])
    expect(out.chat.map((x) => x.session_id)).toEqual(['c1'])
    expect(out.project.map((x) => x.session_id)).toEqual(['p2', 'p1'])
    expect(out.workflow.map((x) => x.session_id)).toEqual(['w1', 'w2'])
  })

  it('an empty input yields three empty buckets, never undefined', () => {
    expect(splitGroupsByKind([])).toEqual({ chat: [], project: [], workflow: [] })
  })
})

describe('group panel menu entries (Desktop tab set, mobile menu)', () => {
  it('a self-made group has members and docs only — no project, no run', () => {
    expect(groupPanelsFor(g('a', 'user_group'))).toEqual(['members', 'docs'])
  })

  it('a project group adds tasks', () => {
    expect(groupPanelsFor(g('b', 'project_group', 'p-1'))).toEqual(['members', 'docs', 'tasks'])
  })

  it('a workflow group swaps tasks for the running round', () => {
    expect(groupPanelsFor(g('c', 'project_group', 'w-1'))).toEqual(['members', 'docs', 'workflow'])
  })

  it('a group with no container id offers nothing to scope: members and docs', () => {
    // A `project_group` row whose project_id has not arrived would otherwise
    // open a tasks panel over `undefined` and show an empty list as a fact.
    expect(groupPanelsFor(g('d', 'project_group'))).toEqual(['members', 'docs'])
  })

  it('every group leads with members and keeps docs second (Desktop order)', () => {
    for (const row of [g('a', 'user_group'), g('b', 'project_group', 'p-1'), g('c', 'project_group', 'w-1')]) {
      const panels = groupPanelsFor(row)
      expect(panels[0]).toBe('members')
      expect(panels[1]).toBe('docs')
      expect(new Set(panels).size).toBe(panels.length)
    }
  })
})
