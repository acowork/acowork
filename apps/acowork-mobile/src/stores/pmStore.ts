/**
 * Projects tab state (design §9).
 *
 * The board is READ-ONLY by design (§2.1): no drag-to-reorder, no create, no
 * edit — those stay on Desktop. What mobile DOES expose is 任务流转,
 * claim/submit/review, because those are one-tap decisions a human makes
 * away from the keyboard, which is the entire point of having a phone app.
 *
 * Tasks are cached per (project, status tab) as FEED PAGES: the first page is
 * 30 rows, and scrolling to the bottom pulls the next 30 (`loadMore`). Before
 * this the whole project came down in one call — a few hundred rows meant a
 * few hundred KB and the same number of server-side blocked/reviewer
 * derivations, for a screen that shows ten.
 *
 * `TaskResponse` already carries `depth` and `parent_id`, so a row is indented
 * from its own payload instead of walking `/tasks/{tid}/children` (N+1 on a
 * phone network). A page can cut a subtask from its parent; with per-status
 * tabs the tree was already broken across tabs, so the indent is a hint, not a
 * guarantee.
 */

import { t as tr } from '../i18n'
import { create } from 'zustand'
import {
  fetchProjectCounts,
  fetchTaskPage,
  fetchProjects,
  fetchTask,
  pmClaimTask,
  pmReviewTask,
  pmSubmitTask,
  type PmProject,
  type PmTask,
} from '../lib/api'

/** The board's status chips: one per status, plus the 全部 catch-all last. */
export type PmChip = 'all' | PmTask['status']

/** One feed page in memory: the rows so far, and whether the server has more. */
export interface PmTaskFeed {
  items: PmTask[]
  hasMore: boolean
}

/** The key a feed lives under. Exported because the view has to read the same
 *  one — a second `${pid}|${chip}` in the screen is a key format defined twice
 *  (change one, the other silently reads an empty feed). */
export const feedKey = (projectId: string, chip: PmChip) => `${projectId}|${chip}`

interface PmStore {
  projects: PmProject[]
  projectsLoaded: boolean
  /** Feed pages, keyed `projectId|chip` (see [`feedKey`]). */
  tasksByProject: Record<string, PmTaskFeed>
  /** Status → count, per project, from `GET /api/pm/projects/counts`
   *  (`all` holds the project total). The tab numbers cannot be counted from
   *  a paged list. */
  countsByProject: Record<string, Record<string, number>>
  activeProjectId: string | null
  activeTask: PmTask | null
  loadingProject: boolean
  /** A next page is in flight — the bottom guard must not fire twice. */
  loadingMore: boolean
  /** A transition is in flight — the buttons must not double-fire. */
  acting: boolean
  error: string | null

  refreshProjects(): Promise<void>
  /** Load (or reload) the first page for one project + status tab. `chip` is
   *  required: which tab opens first is the screen's call, not the store's. */
  openProject(projectId: string, chip: PmChip): Promise<void>
  /** Append the next page of the feed the caller is looking at. */
  loadMore(projectId: string, chip: PmChip): Promise<void>
  openTask(taskId: string): Promise<void>
  /** claim / submit / review; returns the message to show on failure. */
  claim(taskId: string): Promise<string | null>
  submit(taskId: string, text: string): Promise<string | null>
  review(taskId: string, approved: boolean): Promise<string | null>
}

/**
 * A transition returns the fresh `Task`; fold it back into the cache.
 *
 * It must be a MERGE, not a replace. claim/submit/review answer a bare
 * `Task`, while the list endpoint answers `TaskResponse` = `Task` + the
 * derived `depth` / `is_blocked` / `blocked_by`. Replacing wholesale drops
 * those three, so a blocked task loses its 被阻塞于 row the moment it is
 * touched — the badge would vanish and reappear only on a refetch.
 */
export function mergeTask(state: PmStore['tasksByProject'], tid: string, next: PmTask): PmStore['tasksByProject'] {
  const out: PmStore['tasksByProject'] = {}
  for (const [key, feed] of Object.entries(state)) {
    out[key] = feed.items.some((t) => t.id === tid)
      ? { ...feed, items: feed.items.map((t) => (t.id === tid ? { ...t, ...next } : t)) }
      : feed
  }
  return out
}

/** Zustand's setter, narrowed to what `act` actually needs. */
type SetFn = (partial: Partial<PmStore> | ((s: PmStore) => Partial<PmStore>)) => void

/** Run a transition, mapping a rejection into a readable line, not a throw. */
async function act(fn: () => Promise<PmTask>, set: SetFn, tid: string): Promise<string | null> {
  set({ acting: true })
  try {
    const next = await fn()
    set((s) => ({
      tasksByProject: mergeTask(s.tasksByProject, tid, next),
      activeTask: s.activeTask?.id === tid ? { ...s.activeTask, ...next } : s.activeTask,
    }))
    return null
  } catch (e) {
    return e instanceof Error ? e.message : tr('操作失败')
  } finally {
    set({ acting: false })
  }
}

export const usePmStore = create<PmStore>((set, get) => ({
  projects: [],
  projectsLoaded: false,
  tasksByProject: {},
  countsByProject: {},
  activeProjectId: null,
  activeTask: null,
  loadingProject: false,
  loadingMore: false,
  acting: false,
  error: null,

  refreshProjects: async () => {
    try {
      set({ projects: await fetchProjects(), projectsLoaded: true, error: null })
    } catch (e) {
      set({ error: e instanceof Error ? e.message : tr('项目列表加载失败') })
    }
  },

  openProject: async (projectId, chip) => {
    set({ activeProjectId: projectId, loadingProject: true, error: null })
    const key = feedKey(projectId, chip)
    // The tallies are their own endpoint and their own failure: losing them
    // costs the tab numbers, not the list.
    void fetchProjectCounts()
      .then((all) => {
        const mine = all.find((c) => c.project_id === projectId)
        if (!mine) return
        set((s) => ({
          countsByProject: {
            ...s.countsByProject,
            [projectId]: { ...mine.by_status, all: mine.total },
          },
        }))
      })
      .catch(() => {})
    try {
      const page = await fetchTaskPage(projectId, {
        status: chip === 'all' ? undefined : chip,
        offset: 0,
      })
      const items = page.items
      // Guard the switch race: a slow response for project A must not paint
      // over project B if the user moved on. The key carries the chip, so a
      // slow response for a tab the user already left only fills that tab.
      if (get().activeProjectId === projectId) {
        set((s) => ({
          tasksByProject: {
            ...s.tasksByProject,
            [key]: { items, hasMore: page.has_more },
          },
        }))
      }
    } catch (e) {
      set({ error: e instanceof Error ? e.message : tr('任务加载失败') })
    } finally {
      set({ loadingProject: false })
    }
  },

  loadMore: async (projectId, chip) => {
    const key = feedKey(projectId, chip)
    const feed = get().tasksByProject[key]
    if (!feed?.hasMore || get().loadingMore) return
    const before = feed.items
    set({ loadingMore: true })
    try {
      const page = await fetchTaskPage(projectId, {
        status: chip === 'all' ? undefined : chip,
        offset: before.length,
      })
      const rows = page.items
      // The identity check is the stale guard: if the feed was replaced while
      // this page was in flight (a tab switch, a reload), the rows belong to
      // a list nobody is looking at any more.
      if (get().tasksByProject[key]?.items === before) {
        const seen = new Set(before.map((t) => t.id))
        set((s) => ({
          tasksByProject: {
            ...s.tasksByProject,
            [key]: {
              items: [...before, ...rows.filter((t) => !seen.has(t.id))],
              hasMore: page.has_more,
            },
          },
        }))
      }
    } catch (e) {
      set({ error: e instanceof Error ? e.message : tr('任务加载失败') })
    } finally {
      set({ loadingMore: false })
    }
  },

  openTask: async (taskId) => {
    try {
      set({ activeTask: await fetchTask(taskId), error: null })
    } catch (e) {
      set({ error: e instanceof Error ? e.message : tr('任务加载失败') })
    }
  },

  claim: (tid) => act(() => pmClaimTask(tid), set, tid),
  submit: (tid, text) => act(() => pmSubmitTask(tid, text), set, tid),
  review: (tid, approved) => act(() => pmReviewTask(tid, approved), set, tid),
}))
