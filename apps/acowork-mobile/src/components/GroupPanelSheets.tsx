/**
 * The group chat's panels — 成员 / 文档 / 任务 / 工作流.
 *
 * Desktop puts these in a right rail with a tab capsule; mobile has no rail, so
 * each one is the same bottom sheet the member list already was (§6.5: no
 * hover, no anchored popup — a sheet). Which of them a group offers is
 * `lib/groupPanels.ts`, and the menu that opens them lives in
 * `GroupChatScreen`; this file only renders one panel at a time.
 *
 * Data ownership follows the desktop split: the roster is already on the group
 * row (the session list carries `participants`), the doc tree is the shared
 * `docStore` cache (one library, two hosts), and tasks / runs are fetched by
 * the panel that shows them. Tasks and runs deliberately do NOT go through
 * `pmStore.openProject` — that would move the Projects tab's active project as
 * a side effect of looking at a group.
 */

import { t as tr } from '../i18n'
import { useEffect, useMemo, useState, type ReactNode } from 'react'
import { ChevronDown, ChevronRight, FileText, ListChecks, Users, Workflow } from 'lucide-react'
import { Banner, ListRow, Sheet } from './ui'
import { GROUP_PANEL_LABEL, type GroupPanelKind } from '../lib/groupPanels'
import { DocTreeRows } from './DocTreeRows'
import { useDocStore, flatten } from '../stores/docStore'
import { useChatSessionStore } from '../stores/chatSessionStore'
import { docWorkspaceRef } from '../lib/attachedItems'
import { useNavStore } from '../stores/navStore'
import { usePmStore } from '../stores/pmStore'
import {
  fetchChatMessages,
  fetchProjectTasks,
  fetchWorkflowRun,
  fetchWorkflowRuns,
  pmReviewTask,
  type PmTask,
  type PmTaskStatus,
  type PmWorkflowRunDetail,
} from '../lib/api'
import { priorityLabel, runStatusLabel } from '../lib/pmLabels'
import {
  boardColumns,
  canViewExec,
  columnCollapsed,
  EXEC_SCAN_PAGE,
  findTaskExec,
  isAwaitingApprovalToStart,
  needsHumanReview,
  type TaskColumn,
  type TaskExecTarget,
} from '../lib/pmCards'

/* ── 成员 ─────────────────────────────────────────────────────────────── */

export interface GroupMemberRow {
  id: string
  name: string
  isAgent: boolean
  isMe?: boolean
  /** The caller resolves the avatar (it owns the participant → icon rules). */
  avatar?: ReactNode
}

/** The roster. Membership itself is managed on Desktop (a project group's
 *  roster is PM-synced; a self-made group's goes through the member routes),
 *  so this panel reads and says so rather than offering half an editor. */
export function GroupMembersSheet({ rows, loading, onClose }: {
  rows: GroupMemberRow[]
  loading: boolean
  onClose: () => void
}) {
  return (
    <Sheet open onClose={onClose} title={tr('成员 · {{n}}', { n: rows.length })}>
      {rows.map((p) => (
        <ListRow
          key={p.id}
          avatar={p.avatar}
          label={
            <span className="row-title">
              {p.name}
              {p.isAgent ? <span className="group-mention-tag">Agent</span> : null}
            </span>
          }
          hint={p.isMe ? tr('我') : undefined}
        />
      ))}
      {loading && rows.length === 0 ? <div className="chat-sheet-hint">{tr('成员名单加载中')}</div> : null}
      <div className="chat-sheet-hint">
        <Users style={{ width: 12, height: 12, verticalAlign: -2, marginRight: 4 }} aria-hidden />
        {tr('群成员随项目成员同步；增删成员请在桌面端项目页操作。')}
      </div>
    </Sheet>
  )
}

/* ── 文档 ─────────────────────────────────────────────────────────────── */

/** The doc library, browsed in place. Same rows and same lazily-expanded
 *  cache as the Docs tab — one library, two hosts, so an opened directory
 *  stays open in both. A tap hands off to the existing reader screen. */
export function GroupDocsSheet({ chatSessionId, onClose }: {
  /** Present only when this panel sits above a composer that can take a
   *  reference (a group chat). A 1:1 thread sends through the users channel,
   *  which carries files but not references — so there the row opens, it does
   *  not offer a landing the wire cannot deliver. */
  chatSessionId?: string
  onClose: () => void
}) {
  const levels = useDocStore((s) => s.levels)
  const open = useDocStore((s) => s.open)
  const loadingDirs = useDocStore((s) => s.loadingDirs)
  const rootLoading = useDocStore((s) => s.rootLoading)
  const error = useDocStore((s) => s.error)
  const refresh = useDocStore((s) => s.refresh)
  const toggle = useDocStore((s) => s.toggle)
  const openDoc = useDocStore((s) => s.openDoc)
  const push = useNavStore((s) => s.push)

  useEffect(() => {
    void refresh()
  }, [refresh])

  const rows = useMemo(() => flatten(levels, open, loadingDirs), [levels, open, loadingDirs])

  return (
    <Sheet open onClose={onClose} title={tr('文档')}>
      {error ? <Banner tone="error">{error}</Banner> : null}
      <DocTreeRows
        rows={rows}
        onToggle={(dirId) => void toggle(dirId)}
        onOpenDoc={(docId) => {
          void openDoc(docId)
          onClose()
          push('docs/read')
        }}
        /* 「加入对话」 is why this panel exists: reading a document on a phone
         * is rare, pointing the agent at one is not. The reference lands in
         * this group's composer as a chip and the sheet closes — the chip IS
         * the confirmation, so a toast would only cover what the reader is
         * already looking at. */
        onAddToChat={
          chatSessionId
            ? (row) => {
                useChatSessionStore
                  .getState()
                  .addAttachedRef(chatSessionId, docWorkspaceRef(row))
                onClose()
              }
            : undefined
        }
        emptyLabel={rootLoading ? undefined : tr('文档库为空')}
      />
      {rootLoading && rows.length === 0 ? <ListRow label={tr('载入中…')} /> : null}
    </Sheet>
  )
}

/* ── 任务 / 工作流：one tap into the existing detail screen ───────────── */

/** Open a task in the Projects tab's detail screen and get out of the way.
 *  Both panels below end a tap the same way, so the hand-off is written once. */
function useOpenTask(onClose: () => void) {
  const push = useNavStore((s) => s.push)
  return (taskId: string) => {
    void usePmStore.getState().openTask(taskId)
    onClose()
    push('projects/task')
  }
}

/** The project's tasks (a project group's last tab).
 *
 *  The four board columns as collapsible cards with counts — Desktop's
 * `TasksColumnFlow` shrunk to one column per row, because a phone has no
 * horizontal rail. A column that holds work waiting on a human starts open, a
 * tap on the header pins it either way (`lib/pmCards.columnCollapsed`), so the
 * reader never has to hunt for the card that is asking something of them.
 *
 * Not read-only: the two gates a human owns live on the card itself — 通过/驳回
 * (accept a delivery, or let an agent-created task start) and 查看执行, which
 * jumps into the round the task ran. Both are the same calls Desktop's card
 * makes; a decision that can only be made on a laptop is a decision that waits
 * until someone is at a laptop.
 */
export function GroupTasksSheet({
  projectId,
  chatSessionId,
  onClose,
  onOpenExec,
}: {
  projectId: string
  /** The group's transcript: it holds the `execution_round` rows that name
   *  each task's session (ADR-106 D3/D15). */
  chatSessionId: string
  onClose: () => void
  /** The screen owns navigation — hand it the resolved address. */
  onOpenExec: (target: TaskExecTarget) => void
}) {
  const [tasks, setTasks] = useState<PmTask[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [pins, setPins] = useState<Partial<Record<PmTaskStatus, boolean>>>({})
  const [busy, setBusy] = useState<string | null>(null)
  const [execBusy, setExecBusy] = useState<string | null>(null)
  const [rejecting, setRejecting] = useState<string | null>(null)
  const [reason, setReason] = useState('')
  const openTask = useOpenTask(onClose)

  useEffect(() => {
    let cancelled = false
    void fetchProjectTasks(projectId)
      .then((list) => {
        if (!cancelled) setTasks(list)
      })
      .catch((e: unknown) => {
        if (!cancelled) setError(e instanceof Error ? e.message : tr('任务加载失败'))
      })
    return () => {
      cancelled = true
    }
  }, [projectId])

  const columns = useMemo(() => boardColumns(tasks ?? []), [tasks])

  const toggle = (col: TaskColumn) =>
    setPins((prev) => ({ ...prev, [col.status]: !columnCollapsed(col, prev) }))

  /** The decision, then a re-read. The card moves column when it is accepted
   *  or sent back, and a stale list would offer the same buttons again. */
  const review = async (task: PmTask, approved: boolean) => {
    if (busy) return
    setBusy(task.id)
    setError(null)
    try {
      await pmReviewTask(task.id, approved, approved ? undefined : reason.trim() || undefined)
      setRejecting(null)
      setReason('')
      setTasks(await fetchProjectTasks(projectId))
    } catch (e: unknown) {
      setError(e instanceof Error ? e.message : tr('操作失败'))
    } finally {
      setBusy(null)
    }
  }

  const openExec = async (task: PmTask) => {
    if (execBusy) return
    setExecBusy(task.id)
    setNotice(null)
    try {
      const hit = await findTaskExec(
        async (offset) => (await fetchChatMessages(chatSessionId, offset, EXEC_SCAN_PAGE)).messages,
        task.id,
      )
      if (!hit) {
        setNotice(tr('未找到执行会话'))
        return
      }
      onClose()
      onOpenExec(hit)
    } catch {
      setNotice(tr('未找到执行会话'))
    } finally {
      setExecBusy(null)
    }
  }

  return (
    <Sheet open onClose={onClose} title={tr('任务 · {{n}}', { n: tasks?.length ?? 0 })}>
      {error ? <Banner tone="error">{error}</Banner> : null}
      {notice ? <Banner tone="info">{notice}</Banner> : null}
      {!error && tasks === null ? <ListRow label={tr('载入中…')} /> : null}
      {tasks?.length === 0 ? <div className="chat-sheet-hint">{tr('这个项目还没有任务')}</div> : null}
      {(tasks?.length ?? 0) > 0
        ? columns.map((col) => {
            const collapsed = columnCollapsed(col, pins)
            return (
              <section key={col.status} className="task-column">
                <button
                  type="button"
                  className="task-column-head"
                  aria-expanded={!collapsed}
                  onClick={() => toggle(col)}
                >
                  {collapsed ? <ChevronRight size={15} /> : <ChevronDown size={15} />}
                  <span className="task-column-label">{col.label}</span>
                  {col.needsReview ? <span className="task-column-dot" aria-hidden="true" /> : null}
                  <span className="task-column-count">{col.count}</span>
                </button>
                {!collapsed && (
                  <div className="task-column-body">
                    {col.count === 0 ? (
                      <div className="chat-sheet-hint">{tr('这一列还没有任务')}</div>
                    ) : null}
                    {col.tasks.map((task) => (
                      <article className="pm-card" key={task.id}>
                        <button type="button" className="pm-card-title" onClick={() => openTask(task.id)}>
                          {task.title}
                        </button>
                        <div className="pm-card-meta">
                          <span className="pm-card-priority">{priorityLabel(task.priority)}</span>
                          {task.is_blocked ? <span className="pm-card-flag">{tr('已阻塞')}</span> : null}
                          {canViewExec(task) && (
                            <button
                              type="button"
                              className="btn btn-sm btn-solid pm-card-exec"
                              disabled={execBusy === task.id}
                              onClick={() => void openExec(task)}
                            >
                              ▶ {tr('查看执行')}
                            </button>
                          )}
                        </div>
                        {needsHumanReview(task) && (
                          <div className="pm-card-review">
                            {isAwaitingApprovalToStart(task) && (
                              <p className="pm-card-hint">{tr('等待批准开工')}</p>
                            )}
                            {rejecting === task.id ? (
                              <div className="pm-card-reject">
                                <textarea
                                  className="pm-card-reason"
                                  value={reason}
                                  rows={2}
                                  placeholder={tr('驳回原因（可选）')}
                                  onChange={(e) => setReason(e.target.value)}
                                />
                                <div className="pm-card-actions">
                                  <button
                                    type="button"
                                    className="review-btn"
                                    onClick={() => {
                                      setRejecting(null)
                                      setReason('')
                                    }}
                                  >
                                    {tr('取消')}
                                  </button>
                                  <button
                                    type="button"
                                    className="review-btn reject"
                                    disabled={busy === task.id}
                                    onClick={() => void review(task, false)}
                                  >
                                    {tr('确认驳回')}
                                  </button>
                                </div>
                              </div>
                            ) : (
                              <div className="pm-card-actions">
                                <button
                                  type="button"
                                  className="review-btn reject"
                                  onClick={() => {
                                    setRejecting(task.id)
                                    setReason('')
                                  }}
                                >
                                  {tr('驳回')}
                                </button>
                                <button
                                  type="button"
                                  className="review-btn approve"
                                  disabled={busy === task.id}
                                  onClick={() => void review(task, true)}
                                >
                                  {tr('通过')}
                                </button>
                              </div>
                            )}
                          </div>
                        )}
                      </article>
                    ))}
                  </div>
                )}
              </section>
            )
          })
        : null}
    </Sheet>
  )
}

/** Poll cadence while the panel is open, same as Desktop's
 *  `GroupWorkflowPanel`: a running round's nodes start and finish while you
 *  look at it, and a new round can begin. */
const POLL_MS = 3000

/** The workflow's running round (a workflow group's last tab). Only the live
 *  round: finished history belongs to the PM run view, not to "what is
 *  happening now" in a chat. */
export function GroupWorkflowSheet({ workflowId, onClose }: { workflowId: string; onClose: () => void }) {
  const [detail, setDetail] = useState<PmWorkflowRunDetail | null>(null)
  const [loaded, setLoaded] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const openTask = useOpenTask(onClose)

  useEffect(() => {
    let cancelled = false
    const load = async () => {
      try {
        const runs = await fetchWorkflowRuns(workflowId)
        if (cancelled) return
        const live = runs.find((r) => r.status === 'running')
        setDetail(live ? await fetchWorkflowRun(workflowId, live.id) : null)
        setError(null)
      } catch (e) {
        if (!cancelled) setError(e instanceof Error ? e.message : tr('工作流状态加载失败'))
      } finally {
        if (!cancelled) setLoaded(true)
      }
    }
    void load()
    const timer = setInterval(() => void load(), POLL_MS)
    return () => {
      cancelled = true
      clearInterval(timer)
    }
  }, [workflowId])

  // An auto-approving node's task sits at `submitted`; the node definition is
  // what tells that apart from a step waiting for a person.
  const approvalByNode = useMemo(() => {
    const map = new Map<string, 'auto' | 'human'>()
    for (const n of detail?.definition_snapshot?.nodes ?? []) {
      if (n.approval) map.set(n.id, n.approval)
    }
    return map
  }, [detail])

  const tasks = detail?.tasks ?? []

  return (
    <Sheet open onClose={onClose} title={tr('工作流')}>
      {error ? <Banner tone="error">{error}</Banner> : null}
      {!error && !loaded ? <ListRow label={tr('载入中…')} /> : null}
      {loaded && !error && tasks.length === 0 ? (
        <div className="chat-sheet-hint">{tr('当前没有运行中的一轮')}</div>
      ) : null}
      {tasks.map((task) => (
        <ListRow
          key={task.task_id}
          arrow
          onClick={() => openTask(task.task_id)}
          label={<span className="row-title">{task.title}</span>}
          hint={runStatusLabel(task.status, approvalByNode.get(task.node_id))}
        />
      ))}
    </Sheet>
  )
}

/* ── 菜单：面板的入口 ──────────────────────────────────────────────────── */

const PANEL_ICON: Record<GroupPanelKind, ReactNode> = {
  members: <Users size={18} aria-hidden />,
  docs: <FileText size={18} aria-hidden />,
  tasks: <ListChecks size={18} aria-hidden />,
  workflow: <Workflow size={18} aria-hidden />,
}

/** The sheet behind the navbar's trailing action. Desktop shows its tabs side
 *  by side; a phone has no rail to put them on, and a text button in the bar
 *  overflowed its 44px slot — so the bar carries one icon and this carries the
 *  choices, each row already labelled. */
export function GroupPanelMenu({ panels, title, onPick, onClose }: {
  panels: GroupPanelKind[]
  title: string
  onPick: (kind: GroupPanelKind) => void
  onClose: () => void
}) {
  return (
    <Sheet open onClose={onClose} title={title}>
      {panels.map((kind) => (
        <ListRow
          key={kind}
          arrow
          icon={PANEL_ICON[kind]}
          label={<span className="row-title">{tr(GROUP_PANEL_LABEL[kind])}</span>}
          onClick={() => onPick(kind)}
        />
      ))}
    </Sheet>
  )
}
