/**
 * PmDashboard — PM 的工作台：一个页面，三张卡片。
 *
 * 左侧栏原来的「我的待办」是一台**分流器**：band 展开成两行（项目任务 /
 * 工作流任务），点哪一行右 pane 就换成哪一块跨容器看板。它的问题是分流器
 * 本身占掉一整个左侧栏的位置，却只把人送到两个看板入口 —— 工作流在哪、
 * 项目在哪、有没有东西等我批，这三件事仍然散在三个地方。
 *
 * 现在的分工：
 * - **dashboard 是入口**：左侧栏的「我的待办」不再展开两行，点它就是工作台。
 * - **三张卡片 = 三个去处**：工作流、项目、待我审批。卡片不是摘要图，是
 *   真的列表 —— 点一行直接进那个容器 / 打开那个任务，不多一次往返。
 * - **左栏保留容器列表**：项目 / 工作流那两条 band 仍在，因为它们是「挑一
 *   个容器钻进去」的清单，和卡片是同源数据的两种排布。
 *
 * 数据口径：
 * - 工作流 / 项目：各自的 store（`workflowStore` / `projectStore`），页面
 *   挂载时静默补一次装载，避免工作流还没拉过就看到空卡片。
 * - 待我审批：单独一个 store（`approvalStore`）。它不共用 `boardStore` ——
 *   后者同一时刻只装一份 `tasks` 且有归属（project / assignee 作用域），
 *   审批清单是第三种东西（跨容器、按生效审批人过滤），塞进去会污染看板。
 *
 * 「该谁批」由服务端派生（`reviewer` = `reviewer_id ?? 容器 owner`），前端
 * 只做相等判定（`lib/pm-approvals.ts`），不再自己算一遍审批人。
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Check,
  ClipboardCheck,
  FolderKanban,
  LayoutDashboard,
  Workflow,
  X,
} from "lucide-react";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { ProjectAvatar } from "../../components/common/ProjectAvatar";
import { useTranslation } from "../../i18n/useTranslation";
import { docTopBarRow } from "../../lib/ui-styles";
import { cn } from "../../lib/utils";
import { myActorId } from "../../lib/pm-actor";
import { taskOrigin } from "../../lib/pm-my-todo";
import { usePmApprovalStore } from "../../stores/pm/approvalStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { RejectDialog } from "./RejectDialog";
import { useSelfAccount } from "./pmMembers";

/** 一张卡的外壳：标题 + 计数 + 一块自己的滚动区。 */
function DashboardCard({
  icon,
  title,
  count,
  emptyText,
  testId,
  children,
}: {
  icon: React.ReactNode;
  title: string;
  count: number;
  emptyText: string;
  testId: string;
  children: React.ReactNode;
}) {
  return (
    <section
      data-testid={testId}
      className="flex min-h-0 min-w-0 flex-col rounded-[14px] bg-black/[0.04] p-3.5 dark:bg-white/[0.05]"
    >
      <header className="mb-2 flex shrink-0 items-center gap-2">
        <span className="shrink-0 text-text-tertiary" aria-hidden>
          {icon}
        </span>
        <h2 className="min-w-0 flex-1 truncate text-xs font-medium text-text-primary">
          {title}
        </h2>
        <span className="shrink-0 text-10 tabular-nums text-text-tertiary">{count}</span>
      </header>
      {count === 0 ? (
        <p className="px-1 py-2 text-11 text-text-tertiary">{emptyText}</p>
      ) : (
        <OverlayScrollbar fill="flex" className="min-h-0 flex-1">
          <div className="flex flex-col gap-0.5">{children}</div>
        </OverlayScrollbar>
      )}
    </section>
  );
}

export function PmDashboard({ onOpenTask }: { onOpenTask: (taskId: string) => void }) {
  const { t } = useTranslation();
  const self = useSelfAccount();
  const reviewerId = myActorId(self?.user_id);

  const projects = usePmProjectStore((s) => s.projects);
  const projectCounts = usePmProjectStore((s) => s.counts);
  const selectProject = usePmProjectStore((s) => s.selectProject);

  const workflows = usePmWorkflowStore((s) => s.workflows);
  const workflowCounts = usePmWorkflowStore((s) => s.counts);
  const selectWorkflow = usePmWorkflowStore((s) => s.selectWorkflow);
  const loadWorkflows = usePmWorkflowStore((s) => s.loadWorkflows);
  const setActivePane = usePmWorkflowStore((s) => s.setActivePane);

  const approvals = usePmApprovalStore((s) => s.approvals);
  const loadApprovals = usePmApprovalStore((s) => s.load);
  const reviewApproval = usePmApprovalStore((s) => s.review);

  // 工作流列表不一定已经装载过（从别的视图直接进 dashboard），补一次静默装载。
  useEffect(() => {
    void loadWorkflows({ silent: true });
  }, [loadWorkflows]);

  // 审批清单跟着身份走：换账号 / 登出后 reviewerId 变了就重装。
  useEffect(() => {
    void loadApprovals(reviewerId, { silent: true });
  }, [loadApprovals, reviewerId]);

  const openWorkflow = useCallback(
    (id: string) => {
      selectWorkflow(id);
      setActivePane("workflows");
    },
    [selectWorkflow, setActivePane],
  );

  const openProject = useCallback(
    (id: string) => {
      selectProject(id);
      setActivePane("projects");
    },
    [selectProject, setActivePane],
  );

  // 驳回要理由（可选）—— 复用 PM 已经在用的那个对话框，别再画一个。
  const [rejecting, setRejecting] = useState<string | null>(null);
  const rejectTitle = useMemo(
    () => approvals.find((t) => t.id === rejecting)?.title ?? "",
    [approvals, rejecting],
  );

  const approve = useCallback(
    (taskId: string) => {
      void reviewApproval(taskId, true);
    },
    [reviewApproval],
  );

  return (
    <main
      className={cn(CAPSULE_PANE_CN, "flex min-w-0 flex-1 flex-col overflow-hidden bg-page-bg")}
      data-testid="pm-dashboard"
    >
      <div className={docTopBarRow}>
        <span className="flex min-w-0 items-center gap-2 text-xs font-medium text-text-secondary">
          <LayoutDashboard className="h-3.5 w-3.5 shrink-0 text-text-tertiary" aria-hidden />
          <span className="truncate">{t("pm.dashboard")}</span>
        </span>
      </div>

      <OverlayScrollbar fill="flex" className="p-4">
        <div className="grid grid-cols-[repeat(auto-fit,minmax(240px,1fr))] items-start gap-3">
          <DashboardCard
            testId="pm-dashboard-workflows"
            icon={<Workflow className="h-3.5 w-3.5" />}
            title={t("pm.workflows")}
            count={workflows.length}
            emptyText={t("pm.workflowsEmptyTitle")}
          >
            {workflows.map((w) => {
              const c = workflowCounts[w.id];
              return (
                <button
                  key={w.id}
                  type="button"
                  onClick={() => openWorkflow(w.id)}
                  data-testid={`pm-dashboard-workflow-${w.id}`}
                  className="list-row flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                >
                  <ProjectAvatar project={w} scope="workflow" size={22} />
                  <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                    {w.title}
                  </span>
                  {c && c.total > 0 ? (
                    <span className="shrink-0 text-10 tabular-nums text-text-tertiary">
                      {c.total}
                    </span>
                  ) : null}
                </button>
              );
            })}
          </DashboardCard>

          <DashboardCard
            testId="pm-dashboard-projects"
            icon={<FolderKanban className="h-3.5 w-3.5" />}
            title={t("pm.projects")}
            count={projects.length}
            emptyText={t("pm.emptyTitle")}
          >
            {projects.map((p) => {
              const c = projectCounts[p.id];
              return (
                <button
                  key={p.id}
                  type="button"
                  onClick={() => openProject(p.id)}
                  data-testid={`pm-dashboard-project-${p.id}`}
                  className="list-row flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                >
                  <ProjectAvatar project={p} size={22} />
                  <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                    {p.title}
                  </span>
                  {c && c.total > 0 ? (
                    <span className="shrink-0 text-10 tabular-nums text-text-tertiary">
                      {c.total}
                    </span>
                  ) : null}
                </button>
              );
            })}
          </DashboardCard>

          <DashboardCard
            testId="pm-dashboard-approvals"
            icon={<ClipboardCheck className="h-3.5 w-3.5" />}
            title={t("pm.approvals")}
            count={approvals.length}
            emptyText={t("pm.approvalsEmpty")}
          >
            {approvals.map((task) => {
              const origin = taskOrigin(task, projects, workflows);
              return (
                <div
                  key={task.id}
                  data-testid={`pm-dashboard-approval-${task.id}`}
                  className="list-row flex w-full items-center gap-2 rounded-lg px-2 py-1.5"
                >
                  <button
                    type="button"
                    onClick={() => onOpenTask(task.id)}
                    className="min-w-0 flex-1 text-left"
                  >
                    <span className="block truncate text-xs text-text-primary">{task.title}</span>
                    {origin ? (
                      <span className="block truncate text-10 text-text-tertiary">
                        {origin.label}
                      </span>
                    ) : null}
                  </button>
                  <button
                    type="button"
                    onClick={() => approve(task.id)}
                    aria-label={`${t("pm.approvalApprove")} ${task.title}`}
                    data-testid={`pm-dashboard-approve-${task.id}`}
                    className="shrink-0 rounded-md p-1 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-[var(--color-accent)]"
                  >
                    <Check className="h-3.5 w-3.5" aria-hidden />
                  </button>
                  <button
                    type="button"
                    onClick={() => setRejecting(task.id)}
                    aria-label={`${t("pm.approvalReject")} ${task.title}`}
                    data-testid={`pm-dashboard-reject-${task.id}`}
                    className="shrink-0 rounded-md p-1 text-text-tertiary transition-colors hover:bg-danger-solid/10 hover:text-danger-solid"
                  >
                    <X className="h-3.5 w-3.5" aria-hidden />
                  </button>
                </div>
              );
            })}
          </DashboardCard>
        </div>
      </OverlayScrollbar>

      <RejectDialog
        open={rejecting !== null}
        taskTitle={rejectTitle}
        onCancel={() => setRejecting(null)}
        onConfirm={(reason) => {
          const id = rejecting;
          setRejecting(null);
          if (id) void reviewApproval(id, false, reason);
        }}
      />
    </main>
  );
}
