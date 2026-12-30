/**
 * Task detail + 任务流转 (§9).
 *
 * The board is read-only, but a human on a phone CAN still move a task:
 * claim it, submit a result, approve or reject a pending review. Those are
 * the three transitions that need no keyboard and no file browser, which is
 * exactly the set the design keeps (§2.1 "只读看板 + 任务流转").
 *
 * Which buttons appear is derived from the SERVER's state, never from a
 * guess about the user: `status` decides claim/submit, and
 * [`needsHumanReview`] decides review. A task that is not in
 * `in_progress` cannot be submitted, so the button is absent rather than
 * disabled-and-confusing.
 *
 * The review gate is NOT `review_status === 'pending'`. That field answers
 * two different questions depending on `status` (the service's `review_task`
 * disambiguates the same way), and rows written before the 2026-12 revision
 * carry `not_required` while sitting in the acceptance backlog — a screen that
 * re-derived the predicate lost its 通过/驳回 buttons on exactly those tasks.
 * `pmCards.needsHumanReview` is the single owner; the board already uses it.
 *
 * [`needsHumanReview`]: ../../lib/pmCards.ts
 */

import { t as tr } from '../../i18n'
import { useCallback, useEffect, useState } from 'react'
import { useNavStore } from '../../stores/navStore'
import { usePmStore } from '../../stores/pmStore'
import { useForegroundRefresh } from '../../lib/foreground'
import { Banner, ListRow, ListSection } from '../../components/ui'
import { needsHumanReview } from '../../lib/pmCards'
import { EdgeSwipe } from '../../components/EdgeSwipe'
import { NavBar } from '../../components/NavBar'
import { renderMarkdown } from '../../lib/markdown'
import { formatScheduleTime } from '../../lib/time'

const STATUS_LABEL: Record<string, string> = {
  pending: '待处理',
  in_progress: '进行中',
  submitted: '已提交待审核',
  done: '已完成',
  rejected: '已拒绝',
  cancelled: '已取消',
}

const PRIORITY_LABEL: Record<string, string> = { low: '低', normal: '普通', high: '高', urgent: '紧急' }

const TYPE_LABEL: Record<string, string> = {
  task: '任务',
  bug: '缺陷',
  feature: '功能',
  chore: '杂务',
  checkpoint: '检查点',
  milestone: '里程碑',
}

export function TaskDetailScreen() {
  const task = usePmStore((s) => s.activeTask)
  const acting = usePmStore((s) => s.acting)
  const error = usePmStore((s) => s.error)
  const openTask = usePmStore((s) => s.openTask)
  const claim = usePmStore((s) => s.claim)
  const submit = usePmStore((s) => s.submit)
  const review = usePmStore((s) => s.review)
  const pop = useNavStore((s) => s.pop)

  const [note, setNote] = useState<string | null>(null)
  const [submitText, setSubmitText] = useState('')
  const [submitOpen, setSubmitOpen] = useState(false)

  const reload = useCallback(() => {
    if (task) void openTask(task.id)
  }, [task, openTask])
  useForegroundRefresh(reload)

  useEffect(() => setNote(null), [task?.id])

  const run = async (fn: () => Promise<string | null>) => {
    const err = await fn()
    setNote(err ?? tr('已完成'))
  }

  if (!task) {
    return (
      <EdgeSwipe onBack={() => pop()}>
        <div className="screen">
          <NavBar title={tr('任务')} onBack={() => pop()} />
          <div className="empty-state">{tr('任务不存在或已被删除')}</div>
        </div>
      </EdgeSwipe>
    )
  }

  const canClaim = task.status === 'pending'
  const canSubmit = task.status === 'in_progress'
  const canReview = needsHumanReview(task)

  return (
    <EdgeSwipe onBack={() => pop()}>
      <div className="screen">
        <NavBar title={task.title} onBack={() => pop()} />

        <div className="scroll">
          <div className="list-section" role="group" aria-label={tr('任务')}>
            <div className="task-title">{task.title}</div>
            <ListRow label={tr('状态')} value={tr(STATUS_LABEL[task.status] ?? task.status)} />
            <ListRow label={tr('优先级')} value={tr(PRIORITY_LABEL[task.priority] ?? task.priority)} />
            <ListRow label={tr('类型')} value={tr(TYPE_LABEL[task.type] ?? task.type)} />
            <ListRow label={tr('负责人')} value={task.assignee ?? tr('未指派')} />
            {task.start_at ? <ListRow label={tr('开始')} value={formatScheduleTime(Date.parse(task.start_at))} /> : null}
            {task.due_at ? <ListRow label={tr('截止')} value={formatScheduleTime(Date.parse(task.due_at))} /> : null}
            {task.is_blocked ? <ListRow label={tr('被阻塞于')} value={(task.blocked_by ?? []).join('、')} /> : null}
          </div>

          {error || note ? (
            <div style={{ padding: 'var(--space-2) var(--space-4)' }}>
              <Banner tone={note && !error ? 'info' : 'error'}>{error ?? note}</Banner>
            </div>
          ) : null}

          {/* The decision sits under the state it changes, not under the
              payload: a reviewer opens this screen to 通过/驳回, and the 提交
              body is a long markdown dump that would otherwise bury the only
              actionable card on the page. */}
          {canClaim || canSubmit || canReview ? (
            <ListSection title={tr('流转')}>
              {/* The transitions are ACTIONS, so they wear the pill family — a
                  tinted list row reads as a link to another screen, and this one
                  changes server state with no navigation. */}
              {canClaim || canSubmit ? (
                <div className="task-actions">
                  {canClaim ? (
                    <button
                      type="button"
                      className="btn btn-solid"
                      disabled={acting}
                      onClick={() => void run(() => claim(task.id))}
                    >
                      {tr('认领此任务')}
                    </button>
                  ) : null}
                  {canSubmit ? (
                    <button
                      type="button"
                      className="btn btn-accent"
                      disabled={acting}
                      onClick={() => setSubmitOpen((v) => !v)}
                    >
                      {tr('提交结果')}
                    </button>
                  ) : null}
                </div>
              ) : null}
              {canSubmit && submitOpen ? (
                <div className="task-submit">
                  <textarea
                    className="composer-input"
                    rows={3}
                    placeholder={tr('结果说明')}
                    aria-label={tr('结果说明')}
                    value={submitText}
                    onChange={(e) => setSubmitText(e.target.value)}
                  />
                  <button
                    type="button"
                    className="btn btn-accent task-submit-send"
                    disabled={!submitText.trim() || acting}
                    onClick={() => {
                      void run(async () => {
                        const err = await submit(task.id, submitText.trim())
                        if (!err) {
                          setSubmitOpen(false)
                          setSubmitText('')
                        }
                        return err
                      })
                    }}
                  >
                    {tr('提交')}
                  </button>
                </div>
              ) : null}
              {canReview ? (
                <div className="review-actions">
                  <button type="button" className="review-btn reject" disabled={acting} onClick={() => void run(() => review(task.id, false))}>
                    {tr('驳回')}
                  </button>
                  <button type="button" className="review-btn approve" disabled={acting} onClick={() => void run(() => review(task.id, true))}>
                    {tr('通过')}
                  </button>
                </div>
              ) : null}
            </ListSection>
          ) : null}

          {task.description ? (
            <ListSection title={tr('描述')}>
              <div className="task-desc">{renderMarkdown(task.description)}</div>
            </ListSection>
          ) : null}

          {task.result ? (
            <ListSection title={tr('提交结果')}>
              <div className="task-desc">{renderMarkdown(task.result.text)}</div>
            </ListSection>
          ) : null}

          <div className="list-section" role="group" aria-label={tr('编辑')}>
            <ListRow label={tr('编辑任务')} hint={tr('移动端 v1 不提供，请在桌面端')} value={<span className="badge">{tr('桌面端')}</span>} />
          </div>
        </div>
      </div>
    </EdgeSwipe>
  )
}
