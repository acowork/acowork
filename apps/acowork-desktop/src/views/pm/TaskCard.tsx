/**
 * TaskCard — 看板任务卡片（T2-5）。
 *
 * 对齐 UX 设计 §3.4：
 * - 类型图标 + 标题
 * - 优先级徽章（PriorityBadge）
 * - 负责人（assignee 显示名，从 agentStore 解析）
 * - 截止日期（逾期红色高亮）
 * - 子任务计数（childrenOf）
 * - 阻塞标记（is_blocked → 🔒）
 * - dnd-kit useDraggable 作为拖拽源（T2-8 接线拖动流转）
 *
 * ⚠️ 源卡片不贴 dnd-kit 的 active transform。看板用 <DragOverlay> 画跟随指针的那
 * 一份，而 ActiveDraggableContext 里的 transform 带 scaleX/scaleY
 * （dnd-kit core 的 adjustScale：overRect / activeNodeRect），把它贴回源元素
 * 会在指针进入目标列（over = 整列 rect）时把卡片放大好几倍、再被列的
 * overflow-hidden 裁掉。over 还是自己时比值恰好是 1，所以“没离开源卡片时
 * 看起来正常”。源卡片留在原位、只降不透明度，跟随的那份交给 DragOverlay。
 *
 * 卡片造型跟随全应用 ListBox 卡片语法（与右侧设置面板同一套）：
 *   外壳  rounded-md + border-outer + bg-panel-block + overflow-hidden
 *   标题条 panel-block 上的 header 行
 *   正文  border-t border-border-divider + bg-panel-inset
 * 标题与正文是两段（发丝线 + 一档底色差），不是一整块平铺 —— 只对齐底色
 * 而不对齐分段，看上去就是两种卡片。待审核态把琥珀色放在边框 + 标题条上，
 * 分段关系不变。
 */

import { useMemo, useState } from "react";
import { useDraggable, useDroppable } from "@dnd-kit/core";
import { usePmBoardStore } from "../../stores/pm/boardStore";
import { usePmHealthStore } from "../../stores/pm/healthStore";
import { canViewExecSession, openTaskExecSession } from "../../lib/pmTaskExecSession";
import { showToast } from "../../components/common/ToastProvider";
import { useTranslation } from "../../i18n/useTranslation";
import { PriorityBadge } from "./PriorityBadge";
import { TaskTypeIcon } from "./TaskTypeIcon";
import { RejectDialog } from "./RejectDialog";
import { SURFACE_CONTENT_CN, SURFACE_HEAD_CN } from "../../components/common/capsule";
import { cn } from "../../lib/utils";
import { needsHumanReview } from "../../lib/pm-types";
import { taskOrigin } from "../../lib/pm-my-todo";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import type { PmTaskResponse } from "../../lib/pm-types";
import { useActorLabel } from "./pmMembers";

interface TaskCardProps {
  task: PmTaskResponse;
  onOpenTask: (taskId: string) => void;
  className?: string;
  /** 嵌套层级（用于缩进，0 = 列内根任务） */
  depth?: number;
  /**
   * ADR-125 D12：驳回这张卡会连带撤回多少个下游任务。
   *
   * 由看板算好传入（一份 `tasks` 只算一次），卡片不读全局数组 —— 见
   * `views/pm/rejectionBlastRadius.ts`。缺省 0 = 不显示提示条。
   */
  blastRadius?: number;
}

export function TaskCard({
  task,
  onOpenTask,
  className,
  depth = 0,
  blastRadius = 0,
}: TaskCardProps) {
  const { t } = useTranslation();
  const healthy = usePmHealthStore((s) => s.healthy);
  const childCount = usePmBoardStore((s) => s.childrenOf(task.id).length);
  const [rejecting, setRejecting] = useState(false);
  const [openingExec, setOpeningExec] = useState(false);

  // 离线（healthy === false）时禁用拖拽源 —— 看板只读
  const draggableDisabled = healthy === false;
  const { attributes, listeners, setNodeRef: setDragRef, isDragging } = useDraggable({
    id: task.id,
    data: { type: "task", taskId: task.id, status: task.status, projectId: task.project_id },
    disabled: draggableDisabled,
  });

  // T2-9：卡片同时作为 droppable —— 拖到卡片上 → reparent 为子任务
  const { setNodeRef: setDropRef, isOver: dropOver } = useDroppable({
    id: `drop-${task.id}`,
    data: { type: "task", taskId: task.id, status: task.status },
    disabled: draggableDisabled,
  });

  const setRefs = (el: HTMLElement | null) => {
    setDragRef(el);
    setDropRef(el);
  };

  const assigneeName = useActorLabel(task.assignee);
  const creatorName = useActorLabel(task.created_by);

  /** 待人类验收：ADR-125 D5/D6 之后只有一种 —— 已提交、等验收。 */
  const needsReview = needsHumanReview(task);

  // ADR-125 D9/D12: 驳回会连带撤掉"基于这次提交"的下游产出，所以数字必须在
  // **点之前**就在卡片上。
  //
  // 数字由**看板**算好传下来，不在卡片里算：这是一张卡的事实，但是全局数组的
  // 派生量 —— 每张卡自己去扫一遍整块看板，等于把 O(N·E) 的活乘以卡片数，还让
  // 卡片无法被 memo（任何一次 store 写入都会让所有卡重算）。层级上，派生属于
  // 拥有那份数组的地方。

  // 来源徽章：只在**跨容器**的看板（「我的待办」，`assignee` 作用域）里画。
  // 项目/工作流的 container 是它自己的看板，每张卡都写一遍名字是噪声。
  const boardScope = usePmBoardStore((s) => s.scope);
  const projects = usePmProjectStore((s) => s.projects);
  const workflows = usePmWorkflowStore((s) => s.workflows);
  const origin = useMemo(
    () =>
      boardScope?.kind === "assignee" ? taskOrigin(task, projects, workflows) : null,
    [boardScope, task, projects, workflows],
  );

  // 截止日期格式化：MM-DD（跨年带年份），逾期红色
  const dueLabel = task.due_at ? formatDue(task.due_at) : null;
  const overdue = task.due_at ? isOverdue(task.due_at, task.status) : false;

  const handleApprove = async () => {
    await usePmBoardStore.getState().reviewTask(task.id, true);
  };

  const handleReject = async (reason?: string) => {
    setRejecting(false);
    await usePmBoardStore.getState().reviewTask(task.id, false, reason);
  };

  // 审核一条任务时，"它到底干了什么"在它自己的执行 session 里。跳过去而不是
  // 把过程搬上卡片：转录是执行面的职责（ADR-106 D3 只搬坐标）。
  const handleOpenExec = async () => {
    if (openingExec) return;
    setOpeningExec(true);
    try {
      const result = await openTaskExecSession(task.project_id, task.id);
      if (result === "gone") {
        showToast({ type: "info", message: t("chatView.execSessionGone") });
      } else if (result === "not_found") {
        showToast({ type: "info", message: t("pm.review.execNotFound") });
      }
    } catch {
      // 网络 / 服务失败与"没有执行会话"给同一句提示：对点按钮的人而言都是
      // "现在看不到过程"，区别只在日志里。
      showToast({ type: "error", message: t("pm.review.execNotFound") });
    } finally {
      setOpeningExec(false);
    }
  };

  return (
    <>
      <div
        ref={setRefs}
        {...attributes}
        {...listeners}
        role="button"
        tabIndex={0}
        onClick={() => onOpenTask(task.id)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onOpenTask(task.id);
          }
        }}
        className={cn(
          // 外壳 = 卡片的标题带（`SURFACE_HEAD_CN`）：圆角 + 外发丝线，标题条
          // 透出这一层；正文是下面一档（`SURFACE_CONTENT_CN`）。overflow-hidden
          // 让两段共用外圆角，与设置面板的卡片同一副骨架。
          "group dialog-radius w-full overflow-hidden rounded-md border border-border-outer text-left transition-colors",
          SURFACE_HEAD_CN,
          "hover:border-border-strong",
          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-accent)]",
          needsReview && "border-warning-border",
          isDragging && "opacity-40",
          dropOver && "ring-2 ring-[var(--color-accent)]",
          depth > 0 && "ml-4",
          className,
        )}
        aria-label={task.title}
      >
        {/* 标题条 —— 对应 ListBox 卡片 header 行；待审核时整条撑琥珀底色，
            at-a-glance 的语义不变。 */}
        <div
          className={cn(
            "flex items-start gap-1.5 px-2.5 py-1.5",
            needsReview && "bg-warning-surface/70",
          )}
        >
          <TaskTypeIcon type={task.type} className="mt-0.5 text-xs leading-none" />
          <span className="min-w-0 flex-1 text-xs font-medium leading-snug text-text ">
            {task.title}
          </span>
        </div>

        {/* 正文 —— border-t 发丝线 + `SURFACE_CONTENT_CN`：与设置面板卡片的
            展开体完全同一关系（两段之间是线 + 一档明度差）。 */}
        <div
          className={cn(
            "flex flex-wrap items-center gap-x-2 gap-y-1 border-t border-border-divider px-2.5 py-1.5 text-10 text-text-tertiary ",
            SURFACE_CONTENT_CN,
          )}
        >
          {origin && (
            <span
              className="inline-flex min-w-0 items-center gap-0.5"
              title={origin.label}
              data-testid="task-origin"
            >
              <span aria-hidden>{origin.kind === "workflow" ? "⚙" : "📁"}</span>
              <span className="max-w-24 truncate">{origin.label}</span>
            </span>
          )}

          <PriorityBadge priority={task.priority} />

          {task.is_blocked && (
            <span className="inline-flex items-center gap-0.5 text-danger-text" title="blocked">
              🔒
            </span>
          )}

          {assigneeName && (
            <span className="inline-flex min-w-0 items-center gap-0.5">
              <span aria-hidden>👤</span>
              <span className="max-w-24 truncate">{assigneeName}</span>
            </span>
          )}

          {dueLabel && (
            <span
              className={cn(
                "inline-flex items-center gap-0.5",
                overdue ? "font-medium text-danger-text" : "",
              )}
            >
              <span aria-hidden>📅</span>
              {dueLabel}
            </span>
          )}

          {childCount > 0 && (
            <span className="inline-flex items-center gap-0.5" title="subtasks">
              <span aria-hidden>⊞</span>
              {childCount}
            </span>
          )}

          {/* 「查看执行」住在正文元信息行里，因为它是一条**信息**的入口，不是
              裁决：审核条带上那两颗实心按钮决定任务去哪，这颗只回答"它到底
              干了什么"。三态都出（进行中 / 待审核 / 已完成）—— 这三种状态
              背后都有一个或多个执行 session；pending / rejected / cancelled
              上没有可看的东西，就不摆一颗点了会报"未找到"的按钮。 */}
          {/* 工作流节点任务没有项目（`project_id` 为空），执行 session 是按项目
              群聊找的 —— 没有项目就没有可看的地方，按钮不出。 */}
          {canViewExecSession(task.status) && task.project_id && (
            <button
              type="button"
              disabled={draggableDisabled || openingExec}
              onClick={(e) => {
                e.stopPropagation();
                void handleOpenExec();
              }}
              onKeyDown={(e) => e.stopPropagation()}
              className="inline-flex items-center gap-0.5 rounded px-1 py-0.5 text-10 font-medium text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary disabled:cursor-not-allowed disabled:opacity-40 dark:hover:bg-[var(--color-accent)]/15"
            >
              ▶ {t("pm.review.openExec")}
            </button>
          )}
        </div>

        {/* 待审核卡片 —— 创建者 + 批准/拒绝 inline 操作。两种形态：
            submitted = Agent 交活等验收；pending + review_status=pending =
            Agent 刚建的任务等人类批准开工（批准后 status 仍留在待办列，
            由 Agent 自己 pm_claim_task 推进）。第三段同样是发丝线分隔。 */}
        {needsReview && (
          <div className="border-t border-warning-border/70 bg-panel-inset px-2.5 py-1.5">
            {blastRadius > 0 && (
              <p
                data-testid="rejection-blast-radius"
                className="mb-1 rounded bg-warning-surface/60 px-1.5 py-0.5 text-10 text-warning-quiet"
              >
                {t("pm.review.blastRadius", { count: blastRadius })}
              </p>
            )}
            {creatorName && (
              <p className="mb-1.5 text-10 text-text-tertiary ">
                {t("pm.review.createdByLabel")}{" "}
                <span className="font-medium text-warning-quiet">{creatorName}</span>
              </p>
            )}
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                disabled={draggableDisabled}
                onClick={(e) => {
                  e.stopPropagation();
                  void handleApprove();
                }}
                onKeyDown={(e) => e.stopPropagation()}
                className="rounded bg-accent-strong px-2 py-0.5 text-10 font-medium text-white transition-[filter] hover:brightness-90 disabled:cursor-not-allowed disabled:opacity-40"
              >
                ✓ {t("pm.review.approve")}
              </button>
              <button
                type="button"
                disabled={draggableDisabled}
                onClick={(e) => {
                  e.stopPropagation();
                  setRejecting(true);
                }}
                onKeyDown={(e) => e.stopPropagation()}
                className="rounded bg-danger-solid px-2 py-0.5 text-10 font-medium text-white hover:bg-danger-solid"
              >
                ✗ {t("pm.review.reject")}
              </button>
            </div>
          </div>
        )}
      </div>

      {/* 拒绝确认 + 可选理由 */}
      <RejectDialog
        open={rejecting}
        taskTitle={task.title}
        onConfirm={handleReject}
        onCancel={() => setRejecting(false)}
      />
    </>
  );
}

/** 截止日期短格式：本年内 MM-DD，跨年 YYYY-MM-DD */
function formatDue(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 10);
  const now = new Date();
  const sameYear = d.getFullYear() === now.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  return sameYear ? `${mm}-${dd}` : `${d.getFullYear()}-${mm}-${dd}`;
}

/** 逾期判断：有截止且未完成/未提交的已过截止时间 */
function isOverdue(iso: string, status: PmTaskResponse["status"]): boolean {
  if (status === "done" || status === "cancelled" || status === "rejected") return false;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return false;
  return d.getTime() < Date.now();
}
