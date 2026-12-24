/**
 * The board, degraded (§9): the four kanban COLUMNS become a horizontal
 * status chip filter over one list.
 *
 * This is the design's explicit v1 call, not an omission — a drag-and-drop
 * column board is unusable at 390pt, and a horizontally scrolling set of
 * vertical columns is worse. The status tab bar keeps the same information
 * (status and how many) with a tap target that actually works on a thumb.
 *
 * Tasks are one flat list from `GET /projects/{pid}/tasks`, which already
 * carries `depth` / `parent_id`, so a subtask is indented from the same
 * payload rather than re-fetched per parent.
 */

import { t as tr } from '../../i18n'
import { useRef, useState } from 'react'
import { useNavStore } from '../../stores/navStore'
import { feedKey, usePmStore, type PmChip } from '../../stores/pmStore'
import { ListRow, Banner } from '../../components/ui'
import { EdgeSwipe } from '../../components/EdgeSwipe'
import { NavBar } from '../../components/NavBar'
import { Segmented } from '../../components/Segmented'
import { formatListTime } from '../../lib/time'
import { priorityLabel, PM_STATUS_LABEL, statusLabel } from '../../lib/pmLabels'
import type { PmTask } from '../../lib/api'

/** Status chips, `全部` LAST and `待处理` first: 全部 is the catch-all view and
 *  opening the tab on it means pulling the whole project down before the human
 *  has asked for anything. The labels come from the shared status vocabulary —
 *  only the ORDER (and the deliberate omission of 已取消) is the board's own. */
const CHIPS: { id: PmChip; label: string }[] = [
  ...((['pending', 'in_progress', 'submitted', 'done', 'rejected'] as const).map(
    (id) => ({ id, label: PM_STATUS_LABEL[id] }),
  )),
  { id: 'all', label: '全部' },
]

/** How close to the bottom (px) the next page starts loading. About two rows —
 *  early enough that the feed does not visibly stall, late enough not to fetch
 *  pages nobody scrolls to. */
const LOAD_AHEAD = 240

/**
 * ponytail: the feed is paged by status, so a page can arrive without the
 * parent a `depth`-indented row hangs off (and the chips split a tree across
 * two tabs anyway) — the indent is a hint, not a reconstructed tree. Ceiling =
 * a subtask may show `└ ` with no parent visible on that page; the upgrade is
 * to fetch a root task together with its subtree, which needs a server-side
 * "page by root" rule.
 */

export function BoardScreen() {
  const pid = usePmStore((s) => s.activeProjectId)
  const project = usePmStore((s) => s.projects.find((p) => p.id === s.activeProjectId))
  const [chip, setChip] = useState<PmChip>('pending')
  const feed = usePmStore((s) => (pid ? s.tasksByProject[feedKey(pid, chip)] : undefined))
  const counts = usePmStore((s) => (pid ? s.countsByProject[pid] : undefined))
  const loading = usePmStore((s) => s.loadingProject)
  const loadingMore = usePmStore((s) => s.loadingMore)
  const error = usePmStore((s) => s.error)
  const openTask = usePmStore((s) => s.openTask)
  const openProject = usePmStore((s) => s.openProject)
  const loadMore = usePmStore((s) => s.loadMore)
  const pop = useNavStore((s) => s.pop)
  const push = useNavStore((s) => s.push)
  const scroller = useRef<HTMLDivElement>(null)

  const visible = feed?.items ?? []

  const open = (t: PmTask) => {
    void openTask(t.id)
    push('projects/task')
  }

  const pick = (next: PmChip) => {
    setChip(next)
    // A different status is a different feed — page one again, from the top.
    if (scroller.current) scroller.current.scrollTop = 0
    if (pid) void openProject(pid, next)
  }

  const onScroll = () => {
    const el = scroller.current
    if (!el || !pid || !feed?.hasMore) return
    if (el.scrollTop + el.clientHeight >= el.scrollHeight - LOAD_AHEAD) void loadMore(pid, chip)
  }

  return (
    <EdgeSwipe onBack={() => pop()}>
      <div className="screen">
        <NavBar title={project?.title ?? tr('看板')} onBack={() => pop()} />

        <div className="tabs-bar">
          <Segmented<PmChip>
            ariaLabel={tr('状态筛选')}
            value={chip}
            onChange={pick}
            options={CHIPS.map((c) => ({
              value: c.id,
              label: tr(c.label),
              count: counts?.[c.id] ?? 0,
            }))}
          />
        </div>

        {error ? (
          <div style={{ padding: 'var(--space-2) var(--space-4)' }}>
            <Banner tone="error">{error}</Banner>
          </div>
        ) : null}

        <div className="scroll board-feed" ref={scroller} onScroll={onScroll}>
          {loading && !feed ? <ListRow label={tr('载入中…')} /> : null}
          {visible.map((t) => (
            <ListRow
              key={t.id}
              arrow
              onClick={() => open(t)}
              label={
                <span className="row-title">
                  {t.depth > 0 ? <span className="task-indent">└ </span> : null}
                  {t.title}
                  {t.is_blocked ? <span className="badge">{tr('被阻塞')}</span> : null}
                  {t.review_status === 'pending' ? <span className="badge">{tr('需审核')}</span> : null}
                </span>
              }
              hint={`${statusLabel(t.status)} · ${priorityLabel(t.priority)}${
                t.assignee ? ` · ${assigneeLabel(t.assignee)}` : ''
              }`}
              value={formatListTime(Date.parse(t.due_at ?? t.updated_at))}
            />
          ))}
          {loadingMore ? <ListRow label={tr('载入中…')} /> : null}
          {feed && visible.length === 0 ? <ListRow label={tr('该筛选下暂无任务')} /> : null}
        </div>
      </div>
    </EdgeSwipe>
  )
}

/**
 * `assignee` is a human string or an agent INSTANCE id (ADR-073). An
 * instance id is unreadable on a phone, so it is shortened rather than
 * resolved — resolving it would need a directory join the list endpoint
 * does not do.
 */
function assigneeLabel(a: string): string {
  if (a === 'human') return tr('我')
  return /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(a) ? a.slice(0, 8) : a
}
