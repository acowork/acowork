/**
 * PmDashboard — 工作台：五段 shelf（Me / Bots / Projects / Workflows / Docs）。
 *
 * 上一版是三张卡片（工作流 / 项目 / 待我审批）。这一版把"我该干什么、谁在干、
 * 压在哪、最近动了什么"拆成五段，每段 = 一个标题 + 若干张卡，语法与 Apps 首页
 * 的 shelf 一致（标题行 + 卡片体）。
 *
 * 段内再分区：**卡面边界 = 功能边界**。"我的未完成"（此刻的队列）、"等我审批"
 * （唯一能动手的队列）、"完成数"（窗口内的聚合）是三件事，各占一张卡；同一段里
 * 混在一张灰底上会读成一件事的三种说法。表格型卡片另加一行列头，让"这一列是
 * 什么口径"写在数字旁边而不是靠读者猜。
 *
 * ## 三条硬规则（数据在别处，口径在这里）
 *
 * 1. **取不到 ≠ 0**：每段的数据是 `Source<T>`，`state !== "ok"` 时画「—」+
 *    重试。把失败折成 0 会让人觉得"今天什么都没发生"。
 * 2. **口径写在数字旁边，不靠全局时间窗**：此刻 / 累计 / 今天 三种标尺混在
 *    一起时，一个顶栏窗口标签只会撒谎 —— bot token 是全期累计、文档是当天。
 *    所以这一版**没有**时间窗控件；历史统计要等服务端聚合端点（P1）。
 * 3. **卡片不认服务**：取数只经 `stores/dashboardStore`，分组/排序只经
 *    `lib/dashboard/*` 的纯函数。这一段组件只负责画。
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Bot,
  Check,
  FileText,
  FolderKanban,
  LayoutDashboard,
  RefreshCw,
  Workflow,
  X,
} from "lucide-react";
import { AgentAvatar } from "../../components/common/AgentAvatar";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import {
  COUNT_BADGE_BASE_CN,
  COUNT_BADGE_NEUTRAL_CN,
} from "../../components/common/sidebarCountBadge";
import { ProjectAvatar } from "../../components/common/ProjectAvatar";
import { useTranslation } from "../../i18n/useTranslation";
import type { DocRequestRow, DocRow } from "../../lib/dashboard/types";
import { docPathLabel } from "../../lib/dashboard/docLabels";
import {
  buildContainerHistory,
  buildBotRows,
  groupInProgress,
  pickOpenTasks,
  sumTokens,
  sumWorked,
} from "../../lib/dashboard/tasks";
import { durationParts } from "../../lib/dashboard/time";
import { docRequestRowFrom } from "../../lib/dashboard/types";
import { myActorId } from "../../lib/pm-actor";
import { taskOrigin } from "../../lib/pm-my-todo";
import { cn } from "../../lib/utils";
import { cardSurface, docTopBarRow } from "../../lib/ui-styles";
import { useAgentStore } from "../../stores/agentStore";
import { useDashboardStore } from "../../stores/dashboardStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useWorkingClockStore } from "../../stores/workingClockStore";
import { rememberLibraryForDoc } from "../doc/docNav";
import { RejectDialog } from "./RejectDialog";
import { useSelfAccount } from "./pmMembers";

// ────────────────────────────────────────────────────────────────────────────
// 通用外壳
// ────────────────────────────────────────────────────────────────────────────

/**
 * 一段：标题行（图标 + 名字）+ 卡片体。
 *
 * 段标题**不带计数**：一个数在页面上只出现一次 —— 它要么在卡头（这张卡里
 * 有几条），要么在卡身的一个数字里。段标题再挂一个计数，同一个数就会在两个
 * 层级各画一遍，读者得自己判断两者是不是同一个口径。
 *
 * 段标题也**不带口径标签**：口径（此刻 / 本周 / 累计）贴在各张卡的数字旁边。
 * 段标题上一个孤零零的「now」会被读成时间戳，而同一段里的卡口径并不相同
 * （Me 段既有「此刻」的队列，也有「本周」的完成数）—— 段级口径一定在撒谎。
 */
function Section({
  icon,
  title,
  testId,
  children,
}: {
  icon: React.ReactNode;
  title: string;
  testId: string;
  children: React.ReactNode;
}) {
  return (
    <section data-testid={testId} className="flex min-w-0 flex-col gap-2.5">
      <header className="flex items-center gap-2">
        <span
          className="flex h-5 w-5 shrink-0 items-center justify-center rounded-md bg-black/[0.05] text-text-tertiary dark:bg-white/[0.08]"
          aria-hidden
        >
          {icon}
        </span>
        <h2 className="min-w-0 truncate text-xs font-semibold text-text-primary">{title}</h2>
      </header>
      <div className="min-w-0">{children}</div>
    </section>
  );
}

/**
 * 口径徽标：此刻 / 本周 / 累计 / 窗口内。
 *
 * 贴在数字旁边而不是段标题上 —— 一个数字的含义由它自己说明，读者不必往上
 * 找"这一段是什么时候"。
 */
function ScopeChip({ scope }: { scope: string }) {
  return (
    <span className="shrink-0 rounded-full border border-border-divider px-1.5 py-0.5 text-10 text-text-tertiary">
      {scope}
    </span>
  );
}

/** 一行普通条目（可点）。 */
function RowButton({
  onClick,
  testId,
  children,
}: {
  onClick: () => void;
  testId?: string;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      data-testid={testId}
      className="list-row flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
    >
      {children}
    </button>
  );
}

/** 一行"标签 + 数字"。取不到时画「—」，不画 0。 */
function StatLine({
  label,
  value,
  testId,
}: {
  label: string;
  value: number | null;
  testId?: string;
}) {
  return (
    <div
      data-testid={testId}
      className="flex items-center gap-2 px-2 py-1 text-11 text-text-secondary"
    >
      <span className="min-w-0 flex-1 truncate">{label}</span>
      <span
        className={cn("shrink-0", COUNT_BADGE_BASE_CN, "bg-surface-hover text-text-primary")}
      >
        {value === null ? "—" : value}
      </span>
    </div>
  );
}

function EmptyLine({ text }: { text: string }) {
  return <p className="px-1 py-2 text-11 text-text-tertiary">{text}</p>;
}

/**
 * 一个来源的渲染骨架：loading / unavailable / ok 三种形态，缺数据只有一种
 * 画法 —— 「—」+ 重试。
 */
function SourceBody<T>({
  source,
  onRetry,
  isEmpty,
  emptyText,
  children,
}: {
  source: { state: "loading" | "ok" | "unavailable"; data: T | null };
  onRetry: () => void;
  isEmpty: (data: T) => boolean;
  emptyText: string;
  children: (data: T) => React.ReactNode;
}) {
  const { t } = useTranslation();
  if (source.state === "unavailable") {
    return (
      <div className="flex items-center gap-2 px-1 py-2">
        <span className="text-11 text-text-tertiary" data-testid="dashboard-unavailable">
          {t("pm.home.unavailable")}
        </span>
        <button
          type="button"
          onClick={onRetry}
          className="flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-10 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-[var(--color-accent)]"
        >
          <RefreshCw className="h-3 w-3" aria-hidden />
          {t("pm.home.retry")}
        </button>
      </div>
    );
  }
  if (source.state === "loading" || source.data === null) {
    return <p className="px-1 py-2 text-11 text-text-tertiary">—</p>;
  }
  if (isEmpty(source.data)) return <EmptyLine text={emptyText} />;
  return <>{children(source.data)}</>;
}

/**
 * 一张卡片：**头**（名字 + 口径 + 计数）+ **身**（行）+ 可选**脚**（合计）。
 *
 * 一段里可以有 1..n 张 —— 「我的未完成」「等我审批」「本周完成」是三件事，
 * 塞进同一块灰底里会读成一件事的三种说法。卡面边界就是语义边界。
 *
 * 卡头与卡身之间是一道发丝线，不是留白：留白分不开"这是标题"和"这是内容"，
 * 发丝线分得开，而且顺带把"口径"这条元信息固定在标题旁边。
 *
 * `tone="action"` 给唯一那张**能动手**的卡（等我审批）描一圈 accent ——
 * 一页里所有卡长得一样时，用户找不到该点哪里。
 */
function Card({
  label,
  total,
  totalTone = "neutral",
  scope,
  testId,
  tone = "plain",
  columns,
  footer,
  className,
  children,
}: {
  /** 卡片标题；有一段已经有段标题时省略。 */
  label?: string;
  /** 标题右侧的计数；`null` = 取不到（不画 0）。 */
  total?: number | null;
  /** `attention` = 有事等你（红底白字），用于待我审批。 */
  totalTone?: "neutral" | "attention";
  /** 口径标签（此刻 / 本周 / 累计），贴在标题旁边。 */
  scope?: string;
  testId: string;
  /** `action` = 这一张能动手（accent 描边）。 */
  tone?: "plain" | "action";
  /** 表格卡的列头（在卡头与卡身之间）。 */
  columns?: React.ReactNode;
  /** 卡脚（合计行）。 */
  footer?: React.ReactNode;
  /** 栅格跨度。 */
  className?: string;
  children: React.ReactNode;
}) {
  const attention =
    totalTone === "attention" && typeof total === "number" && total > 0;
  return (
    <div
      data-testid={testId}
      className={cn(
        cardSurface,
        "flex min-w-0 flex-col",
        tone === "action" &&
          "bg-[var(--color-accent)]/[0.07] ring-1 ring-[var(--color-accent)]/30",
        className,
      )}
    >
      {label ? (
        <header className="flex items-center gap-2 border-b border-border-divider/60 px-3 py-2">
          <span className="min-w-0 flex-1 truncate text-11 font-medium text-text-secondary">
            {label}
          </span>
          {scope ? <ScopeChip scope={scope} /> : null}
          {total === undefined ? null : (
            <span
              className={cn(
                "shrink-0",
                attention
                  ? cn(COUNT_BADGE_BASE_CN, "bg-danger-solid text-white")
                  : COUNT_BADGE_NEUTRAL_CN,
              )}
              data-testid={attention ? `${testId}-attention-count` : undefined}
            >
              {total === null ? "—" : total}
            </span>
          )}
        </header>
      ) : null}
      {columns}
      <div className="flex min-w-0 flex-col px-1 py-1">{children}</div>
      {footer ? (
        <div className="border-t border-border-divider/60 px-3 py-1.5 text-10 text-text-tertiary">
          {footer}
        </div>
      ) : null}
    </div>
  );
}

// ────────────────────────────────────────────────────────────────────────────
// 视图
// ────────────────────────────────────────────────────────────────────────────

export function PmDashboard({ onOpenTask }: { onOpenTask: (taskId: string) => void }) {
  const { t } = useTranslation();
  const self = useSelfAccount();
  const actorId = myActorId(self?.user_id);

  // ── 来源 ──
  const approvals = useDashboardStore((s) => s.approvals);
  const myTasks = useDashboardStore((s) => s.myTasks);
  const inProgress = useDashboardStore((s) => s.inProgress);
  const tokens = useDashboardStore((s) => s.tokens);
  const worked = useDashboardStore((s) => s.worked);
  const docRequests = useDashboardStore((s) => s.docRequests);
  const recentDocs = useDashboardStore((s) => s.recentDocs);
  const stats = useDashboardStore((s) => s.stats);
  const projectStats = useDashboardStore((s) => s.projectStats);
  const workflowStats = useDashboardStore((s) => s.workflowStats);
  const statsWindow = useDashboardStore((s) => s.statsWindow);
  const loadApprovals = useDashboardStore((s) => s.loadApprovals);
  const loadMyTasks = useDashboardStore((s) => s.loadMyTasks);
  const loadInProgress = useDashboardStore((s) => s.loadInProgress);
  const loadTokens = useDashboardStore((s) => s.loadTokens);
  const loadWorked = useDashboardStore((s) => s.loadWorked);
  const loadDocRequests = useDashboardStore((s) => s.loadDocRequests);
  const loadRecentDocs = useDashboardStore((s) => s.loadRecentDocs);
  const loadStats = useDashboardStore((s) => s.loadStats);
  const loadContainerStats = useDashboardStore((s) => s.loadContainerStats);
  const review = useDashboardStore((s) => s.review);
  const resetSignals = useDashboardStore((s) => s.reset);

  // ── 容器名单与导航 ──
  const projects = usePmProjectStore((s) => s.projects);
  const selectProject = usePmProjectStore((s) => s.selectProject);
  const workflows = usePmWorkflowStore((s) => s.workflows);
  const selectWorkflow = usePmWorkflowStore((s) => s.selectWorkflow);
  const loadWorkflows = usePmWorkflowStore((s) => s.loadWorkflows);
  const setActivePane = usePmWorkflowStore((s) => s.setActivePane);

  // ── 活跃 bot ──
  const agents = useAgentStore((s) => s.agents);
  const aliveAgents = useMemo(
    () =>
      Object.values(agents)
        .map((storage) => storage.meta)
        .filter((meta) => meta.alive),
    [agents],
  );
  const aliveKey = aliveAgents.map((a) => a.instance_id).join(",");
  const workingSince = useWorkingClockStore((s) => s.workingSince);
  const clockNow = useWorkingClockStore((s) => s.now);

  // 换账号必须清掉上一份数字（否则卡片会先画出别人的审批与 token）。
  useEffect(() => {
    resetSignals();
  }, [actorId, resetSignals]);

  useEffect(() => {
    void loadWorkflows({ silent: true });
  }, [loadWorkflows]);

  useEffect(() => {
    void loadApprovals(actorId);
    void loadMyTasks(actorId);
    void loadInProgress();
    void loadDocRequests();
    void loadRecentDocs();
    // P0 不挂时间窗控件：先固定看"本周"，窗口切换是 P1 的界面活（服务端
    // 已经支持 week/month/all，见 `pmApi.taskStats`）。
    void loadStats(actorId, "week");
    // 两张历史卡各一份横截面：项目 / 工作流各自独立取数，一个挂了不连坐。
    void loadContainerStats("projects", "week");
    void loadContainerStats("workflows", "week");
  }, [
    actorId,
    loadApprovals,
    loadMyTasks,
    loadInProgress,
    loadDocRequests,
    loadRecentDocs,
    loadStats,
    loadContainerStats,
  ]);

  useEffect(() => {
    if (!aliveKey) return;
    void loadTokens(aliveKey.split(","));
    void loadWorked(aliveKey.split(","));
  }, [aliveKey, loadTokens, loadWorked]);

  // ── 纯派生 ──
  const names = useMemo(
    () => ({ projects, workflows }),
    [projects, workflows],
  );
  const openTasks = useMemo(
    () => (myTasks.data ? pickOpenTasks(myTasks.data, names) : null),
    [myTasks.data, names],
  );
  const running = useMemo(
    () => (inProgress.data ? groupInProgress(inProgress.data, names) : null),
    [inProgress.data, names],
  );
  /**
   * 两张卡各有各的来源，**不交叉**：实时卡吃任务表（`inProgress`），历史卡吃
   * 聚合表（`*Stats`）。历史卡的输入里没有"在不在跑"这个字段，所以它想漏掉
   * 一个空闲容器都做不到 —— 这一层分离就是"历史数据"能显示出来的原因。
   */
  const projectHistory = useMemo(
    () => buildContainerHistory(projectStats.data?.containers ?? null),
    [projectStats.data],
  );
  const workflowHistory = useMemo(
    () => buildContainerHistory(workflowStats.data?.containers ?? null),
    [workflowStats.data],
  );
  /**
   * 文档路径里的容器目录是**项目 id**（`Projects/p-66e68d1a/…`）。首屏七行路径
   * 有七次同一个 id 时一行都读不出区别，所以显示前换成名字 —— 转换是纯函数，
   * 打不开的 id 原样保留（见 `docPathLabel`）。
   */
  const docContainers = useMemo(
    () => [...projects, ...workflows],
    [projects, workflows],
  );
  const botRows = useMemo(
    () => buildBotRows({ agents: aliveAgents, workingSince, tokens, worked }),
    [aliveAgents, workingSince, tokens, worked],
  );
  const tokenTotal = useMemo(() => sumTokens(botRows), [botRows]);
  const workedTotal = useMemo(() => sumWorked(botRows), [botRows]);
  const workingCount = botRows.filter((row) => row.working).length;
  const docRows = useMemo<DocRow[]>(
    () => recentDocs.data?.rows ?? [],
    [recentDocs.data],
  );
  const requestRows = useMemo<DocRequestRow[]>(
    () => (docRequests.data ?? []).map(docRequestRowFrom),
    [docRequests.data],
  );

  // ── 动作 ──
  const openProject = useCallback(
    (id: string) => {
      selectProject(id);
      setActivePane("projects");
    },
    [selectProject, setActivePane],
  );
  const setDetailMode = usePmWorkflowStore((s) => s.setDetailMode);
  const openWorkflow = useCallback(
    (id: string) => {
      // From the live list → run canvas (approve + docs), not the editor.
      setDetailMode("run");
      selectWorkflow(id);
      setActivePane("workflows");
    },
    [selectWorkflow, setActivePane, setDetailMode],
  );
  /** Docs 视图吃 `docEditorStore.requestOpen`，不是聊天侧的 fileEditorStore。 */
  const openDoc = useCallback((row: DocRow) => {
    rememberLibraryForDoc(row.docId);
    void useDocEditorStore.getState().requestOpen(row.docId);
    useLayoutStore.getState().requestNavView("docs");
  }, []);

  const [rejecting, setRejecting] = useState<string | null>(null);
  const approvalList = approvals.data ?? [];
  const rejectTitle = useMemo(
    () => approvalList.find((task) => task.id === rejecting)?.title ?? "",
    [approvalList, rejecting],
  );

  /**
   * 毫秒 → 「3 小时 20 分」/「20 分钟」。实时时长与本周累计共用一套措辞：
   * 两者是同一个量纲的两种窗口，文案分家只会让同一个数在两处读起来不同。
   */
  const durationLabel = useCallback(
    (ms: number): string => {
      const parts = durationParts(ms);
      if (parts.hours > 0) {
        return t("pm.home.workedHours", {
          hours: parts.hours,
          minutes: parts.minutes,
        });
      }
      return t("pm.home.workedMinutes", { minutes: parts.minutes });
    },
    [t],
  );

  const workingLabel = useCallback(
    (since: number | null): string => {
      if (since === null) return t("pm.home.working");
      return durationLabel(clockNow - since);
    },
    [clockNow, durationLabel, t],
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

      <OverlayScrollbar fill="flex" className="px-4 py-3">
        <div className="mx-auto flex w-full max-w-[980px] flex-col gap-5">
          {/* ── Me ── */}
          <Section
            testId="pm-dashboard-me"
            icon={<Check className="h-3.5 w-3.5" />}
            title={t("pm.home.me")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-12">
              <Card
                testId="pm-dashboard-me-open"
                className="md:col-span-5"
                label={t("pm.home.myOpenTasks")}
                total={openTasks ? openTasks.total : null}
              >
                <SourceBody
                  source={myTasks}
                  onRetry={() => void loadMyTasks(actorId, { force: true })}
                  isEmpty={(data) => pickOpenTasks(data, names).total === 0}
                  emptyText={t("pm.home.myOpenTasksEmpty")}
                >
                  {(data) =>
                    pickOpenTasks(data, names).rows.map((row) => (
                      <RowButton
                        key={row.id}
                        testId={`pm-dashboard-task-${row.id}`}
                        onClick={() => onOpenTask(row.id)}
                      >
                        <span className="min-w-0 flex-1">
                          <span className="block truncate text-xs text-text-primary">
                            {row.title}
                          </span>
                          {row.container ? (
                            <span className="block truncate text-10 text-text-tertiary">
                              {row.container}
                            </span>
                          ) : null}
                        </span>
                      </RowButton>
                    ))
                  }
                </SourceBody>
              </Card>

              <Card
                testId="pm-dashboard-me-approvals"
                className="md:col-span-4"
                tone="action"
                label={t("pm.approvals")}
                total={approvals.state === "ok" ? approvalList.length : null}
                totalTone="attention"
              >
                <SourceBody
                  source={approvals}
                  onRetry={() => void loadApprovals(actorId, { force: true })}
                  isEmpty={(data) => data.length === 0}
                  emptyText={t("pm.approvalsEmpty")}
                >
                  {(data) =>
                    data.map((task) => {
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
                            <span className="block truncate text-xs text-text-primary">
                              {task.title}
                            </span>
                            {origin ? (
                              <span className="block truncate text-10 text-text-tertiary">
                                {origin.label}
                              </span>
                            ) : null}
                          </button>
                          <button
                            type="button"
                            onClick={() => void review(task.id, true)}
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
                    })
                  }
                </SourceBody>
              </Card>

              {/*
                窗口内的完成情况：这一格只能由服务端聚合给出 —— 已完成的卡
                不在"指派给我的未完成任务"里，前端数不出来。`open` 与
                `done` 并排，标尺各不相同，所以各自带口径标签。
              */}
              <Card
                testId="pm-dashboard-me-stats"
                className="md:col-span-3"
                label={t("pm.home.doneLabel")}
                scope={
                  statsWindow === "month"
                    ? t("pm.home.scopeMonth")
                    : statsWindow === "all"
                      ? t("pm.home.scopeTotal")
                      : t("pm.home.scopeWeek")
                }
                total={stats.state === "ok" && stats.data ? stats.data.totals.done : null}
              >
                <SourceBody
                  source={stats}
                  onRetry={() => void loadStats(actorId, statsWindow, { force: true })}
                  isEmpty={() => false}
                  emptyText=""
                >
                  {(data) => (
                    <div className="flex flex-col gap-0.5">
                      {/* 只放窗口口径：`在途` 是"此刻"的数，已经在左边那张
                          「我的未完成」的计数里了 —— 同一张卡里并排两个标尺，
                          读者会以为它们能相加。 */}
                      <StatLine
                        testId="pm-dashboard-me-submitted"
                        label={t("pm.home.submittedLabel")}
                        value={data.totals.submitted}
                      />
                    </div>
                  )}
                </SourceBody>
              </Card>
            </div>
          </Section>

          {/* ── Bots ── */}
          <Section
            testId="pm-dashboard-bots"
            icon={<Bot className="h-3.5 w-3.5" />}
            title={t("pm.home.bots")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-12">
              {/* NOW: who is working, and for how long. */}
              <Card
                testId="pm-dashboard-bots-live"
                className="md:col-span-4"
                label={t("pm.home.botsLive")}
                total={workingCount}
              >
                {botRows.filter((row) => row.working).length === 0 ? (
                  <EmptyLine text={t("pm.home.botsLiveEmpty")} />
                ) : (
                  botRows
                    .filter((row) => row.working)
                    .map((row) => (
                      <div
                        key={row.instanceId}
                        data-testid={`pm-dashboard-bot-${row.instanceId}`}
                        className="list-row flex w-full items-center gap-2 rounded-lg px-2 py-1.5"
                      >
                        <span className="shrink-0 rounded-full ring-2 ring-[var(--color-accent)]/60">
                          <AgentAvatar
                            agentId={row.instanceId}
                            displayName={row.name}
                            avatarUrl={row.avatar}
                            version={row.version}
                            builtinAvatarId={row.builtinAvatarId}
                            size={20}
                          />
                        </span>
                        <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                          {row.name}
                        </span>
                        <span
                          className={cn(
                            "shrink-0",
                            COUNT_BADGE_BASE_CN,
                            "bg-surface-hover text-[var(--color-accent)]",
                          )}
                        >
                          {workingLabel(row.workingSince)}
                        </span>
                      </div>
                    ))
                )}
              </Card>

              {/* HISTORY: this week's working time + all-time tokens. Two
                  different measurement scopes, each labelled at its number. */}
              <Card
                testId="pm-dashboard-bots-stats"
                className="md:col-span-8"
                label={t("pm.home.botsStats")}
                columns={
                  <div className="flex w-full items-center gap-2 border-b border-border-divider/40 px-2 py-1 text-10 text-text-tertiary">
                    <span className="min-w-0 flex-1">{t("pm.home.colBot")}</span>
                    <span className="w-28 shrink-0 text-right">{t("pm.home.colWeek")}</span>
                    <span className="w-20 shrink-0 text-right">{t("pm.home.colTokens")}</span>
                  </div>
                }
                footer={
                  botRows.length === 0 ? null : (
                    <div className="flex flex-wrap items-center gap-x-2">
                      <span data-testid="pm-dashboard-bots-worked-total">
                        {t("pm.home.workedTotal", {
                          duration:
                            workedTotal.state === "ok"
                              ? durationLabel(workedTotal.data ?? 0)
                              : "—",
                        })}
                      </span>
                      <span aria-hidden="true">·</span>
                      <span>
                        {t("pm.home.tokensTotal", {
                          total:
                            tokenTotal.state === "ok"
                              ? formatTokens(tokenTotal.data ?? 0)
                              : "—",
                        })}
                      </span>
                    </div>
                  )
                }
              >
                {botRows.length === 0 ? (
                  <EmptyLine text={t("pm.home.botsStatsEmpty")} />
                ) : (
                  <>
                    {botRows.map((row) => (
                      <div
                        key={row.instanceId}
                        data-testid={`pm-dashboard-bot-history-${row.instanceId}`}
                        className="flex w-full items-center gap-2 px-2 py-1"
                      >
                        <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                          {row.name}
                        </span>
                        <span
                          className="w-28 shrink-0 text-right"
                          data-testid={`pm-dashboard-bot-worked-${row.instanceId}`}
                        >
                          <span
                            className={cn(
                              COUNT_BADGE_BASE_CN,
                              "bg-surface-hover text-text-secondary",
                            )}
                          >
                            {row.workedMs.state === "ok"
                              ? durationLabel(row.workedMs.data ?? 0)
                              : "—"}
                          </span>
                        </span>
                        <span
                          className="w-20 shrink-0 text-right"
                          data-testid={`pm-dashboard-bot-tokens-${row.instanceId}`}
                        >
                          <span
                            className={cn(
                              COUNT_BADGE_BASE_CN,
                              "bg-surface-hover text-text-tertiary",
                            )}
                          >
                            {row.tokens.state === "ok"
                              ? formatTokens(row.tokens.data ?? 0)
                              : "—"}
                          </span>
                        </span>
                      </div>
                    ))}
                  </>
                )}
              </Card>
            </div>
          </Section>

          {/* ── Projects ── */}
          <Section
            testId="pm-dashboard-projects"
            icon={<FolderKanban className="h-3.5 w-3.5" />}
            title={t("pm.projects")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-12">
              {/* NOW: which containers have work in flight. */}
              <Card
                testId="pm-dashboard-projects-card"
                className="md:col-span-5"
                label={t("pm.home.projectsLive")}
                total={running ? running.projects.length : null}
              >
                <SourceBody
                  source={inProgress}
                  onRetry={() => void loadInProgress({ force: true })}
                  isEmpty={(data) => groupInProgress(data, names).projects.length === 0}
                  emptyText={t("pm.home.projectsEmpty")}
                >
                  {(data) =>
                    groupInProgress(data, names).projects.map((container) => (
                      <RowButton
                        key={container.id}
                        testId={`pm-dashboard-project-${container.id}`}
                        onClick={() => openProject(container.id)}
                      >
                        {containerProject(projects, container.id) ? (
                          <ProjectAvatar
                            project={containerProject(projects, container.id)!}
                            size={22}
                          />
                        ) : null}
                        <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                          {container.title ?? t("pm.home.unknownContainer")}
                        </span>
                        <span
                          className={cn(
                            "shrink-0",
                            COUNT_BADGE_BASE_CN,
                            "bg-surface-hover text-text-tertiary",
                          )}
                        >
                          {container.tasks.length}
                        </span>
                      </RowButton>
                    ))
                  }
                </SourceBody>
              </Card>

              {/* HISTORY: what each container finished inside the window. Its
                  input is the aggregate, never the task list — a container that
                  finished all week and is idle right now belongs here. */}
              <Card
                testId="pm-dashboard-projects-stats"
                className="md:col-span-7"
                label={t("pm.home.projectsStats")}
                scope={t("pm.home.scopeWeek")}
                columns={
                  <div className="flex w-full items-center gap-2 border-b border-border-divider/40 px-2 py-1 text-10 text-text-tertiary">
                    <span className="min-w-0 flex-1">{t("pm.home.colContainer")}</span>
                    <span className="w-20 shrink-0 text-right">{t("pm.home.colDone")}</span>
                  </div>
                }
              >
                <SourceBody
                  source={projectStats}
                  onRetry={() => void loadContainerStats("projects", "week", { force: true })}
                  isEmpty={() => projectHistory.rows.length === 0}
                  emptyText={t("pm.home.statsEmpty")}
                >
                  {() => (
                    <>
                      {projectHistory.rows.map((container) => (
                        <RowButton
                          key={container.id}
                          testId={`pm-dashboard-projects-stats-row-${container.id}`}
                          onClick={() => openProject(container.id)}
                        >
                          <span className="flex min-w-0 flex-1 items-center gap-1.5">
                            <span className="min-w-0 truncate text-xs text-text-primary">
                              {container.title ?? t("pm.home.unknownContainer")}
                            </span>
                            {container.window !== null && container.window.rejected > 0 ? (
                              <span
                                className="shrink-0 rounded-full bg-danger-solid/10 px-1.5 text-10 tabular-nums text-danger-solid"
                                data-testid={`pm-dashboard-projects-stats-rejected-${container.id}`}
                              >
                                {t("pm.home.statRejected", { count: container.window.rejected })}
                              </span>
                            ) : null}
                          </span>
                          <span
                            className="w-20 shrink-0 text-right"
                            data-testid={`pm-dashboard-projects-stats-done-${container.id}`}
                          >
                            <span
                              className={cn(
                                COUNT_BADGE_BASE_CN,
                                "bg-surface-hover text-text-secondary",
                              )}
                            >
                              {container.window === null ? "—" : container.window.done}
                            </span>
                          </span>
                        </RowButton>
                      ))}
                      {projectHistory.truncatedBy > 0 ? (
                        <p
                          className="px-2 pt-1 text-10 text-text-tertiary"
                          data-testid="pm-dashboard-projects-stats-more"
                        >
                          {t("pm.home.statsMore", { count: projectHistory.truncatedBy })}
                        </p>
                      ) : null}
                    </>
                  )}
                </SourceBody>
              </Card>
            </div>
          </Section>


          {/* ── Workflows ── */}
          <Section
            testId="pm-dashboard-workflows"
            icon={<Workflow className="h-3.5 w-3.5" />}
            title={t("pm.workflows")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-12">
              {/* NOW: which containers have work in flight. */}
              <Card
                testId="pm-dashboard-workflows-card"
                className="md:col-span-5"
                label={t("pm.home.workflowsLive")}
                total={running ? running.workflows.length : null}
              >
                <SourceBody
                  source={inProgress}
                  onRetry={() => void loadInProgress({ force: true })}
                  isEmpty={(data) => groupInProgress(data, names).workflows.length === 0}
                  emptyText={t("pm.home.workflowsEmpty")}
                >
                  {(data) =>
                    groupInProgress(data, names).workflows.map((container) => {
                      // Attention: pending reviews for this workflow (待我审批),
                      // or any in-flight task already submitted for human gate.
                      const pendingMine = approvalList.filter(
                        (task) => task.workflow_id === container.id,
                      ).length;
                      const submittedLive = container.tasks.filter(
                        (task) => task.status === "submitted",
                      ).length;
                      const attention = Math.max(pendingMine, submittedLive);
                      return (
                      <RowButton
                        key={container.id}
                        testId={`pm-dashboard-workflow-${container.id}`}
                        onClick={() => openWorkflow(container.id)}
                      >
                        {containerProject(workflows, container.id) ? (
                          <ProjectAvatar
                            project={containerProject(workflows, container.id)!}
                            scope="workflow"
                            size={22}
                          />
                        ) : null}
                        <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                          {container.title ?? t("pm.home.unknownContainer")}
                        </span>
                        {attention > 0 ? (
                          <span
                            className={cn(
                              "shrink-0",
                              COUNT_BADGE_BASE_CN,
                              "bg-danger-solid text-white",
                            )}
                            data-testid={`pm-dashboard-workflow-attention-${container.id}`}
                            title={t("pm.home.workflowAttention")}
                          >
                            {attention}
                          </span>
                        ) : (
                          <span
                            className={cn(
                              "shrink-0",
                              COUNT_BADGE_BASE_CN,
                              "bg-surface-hover text-text-tertiary",
                            )}
                          >
                            {container.tasks.length}
                          </span>
                        )}
                      </RowButton>
                      );
                    })
                  }
                </SourceBody>
              </Card>

              {/* HISTORY: what each container finished inside the window. Its
                  input is the aggregate, never the task list — a container that
                  finished all week and is idle right now belongs here. */}
              <Card
                testId="pm-dashboard-workflows-stats"
                className="md:col-span-7"
                label={t("pm.home.workflowsStats")}
                scope={t("pm.home.scopeWeek")}
                columns={
                  <div className="flex w-full items-center gap-2 border-b border-border-divider/40 px-2 py-1 text-10 text-text-tertiary">
                    <span className="min-w-0 flex-1">{t("pm.home.colContainer")}</span>
                    <span className="w-20 shrink-0 text-right">{t("pm.home.colDone")}</span>
                  </div>
                }
              >
                <SourceBody
                  source={workflowStats}
                  onRetry={() => void loadContainerStats("workflows", "week", { force: true })}
                  isEmpty={() => workflowHistory.rows.length === 0}
                  emptyText={t("pm.home.statsEmpty")}
                >
                  {() => (
                    <>
                      {workflowHistory.rows.map((container) => (
                        <RowButton
                          key={container.id}
                          testId={`pm-dashboard-workflows-stats-row-${container.id}`}
                          onClick={() => openWorkflow(container.id)}
                        >
                          <span className="flex min-w-0 flex-1 items-center gap-1.5">
                            <span className="min-w-0 truncate text-xs text-text-primary">
                              {container.title ?? t("pm.home.unknownContainer")}
                            </span>
                            {container.window !== null && container.window.rejected > 0 ? (
                              <span
                                className="shrink-0 rounded-full bg-danger-solid/10 px-1.5 text-10 tabular-nums text-danger-solid"
                                data-testid={`pm-dashboard-workflows-stats-rejected-${container.id}`}
                              >
                                {t("pm.home.statRejected", { count: container.window.rejected })}
                              </span>
                            ) : null}
                          </span>
                          <span
                            className="w-20 shrink-0 text-right"
                            data-testid={`pm-dashboard-workflows-stats-done-${container.id}`}
                          >
                            <span
                              className={cn(
                                COUNT_BADGE_BASE_CN,
                                "bg-surface-hover text-text-secondary",
                              )}
                            >
                              {container.window === null ? "—" : container.window.done}
                            </span>
                          </span>
                        </RowButton>
                      ))}
                      {workflowHistory.truncatedBy > 0 ? (
                        <p
                          className="px-2 pt-1 text-10 text-text-tertiary"
                          data-testid="pm-dashboard-workflows-stats-more"
                        >
                          {t("pm.home.statsMore", { count: workflowHistory.truncatedBy })}
                        </p>
                      ) : null}
                    </>
                  )}
                </SourceBody>
              </Card>
            </div>
          </Section>


          {/* ── Docs ── */}
          <Section
            testId="pm-dashboard-docs"
            icon={<FileText className="h-3.5 w-3.5" />}
            title={t("pm.home.docs")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-12">
              <Card
                testId="pm-dashboard-docs-today"
                className="md:col-span-7"
                label={t("pm.home.docsToday")}
                total={recentDocs.data ? docRows.length : null}
              >
                <SourceBody
                  source={recentDocs}
                  onRetry={() => void loadRecentDocs({ force: true })}
                  isEmpty={(data) => data.rows.length === 0}
                  emptyText={t("pm.home.docsTodayEmpty")}
                >
                  {(data) => (
                    <>
                      {data.rows.map((row) => (
                        <RowButton
                          key={row.docId}
                          testId={`pm-dashboard-doc-${row.docId}`}
                          onClick={() => openDoc(row)}
                        >
                          <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                            {docPathLabel(row.path, docContainers)}
                          </span>
                        </RowButton>
                      ))}
                      {data.truncated ? (
                        <p
                          className="px-2 pt-1 text-10 text-text-tertiary"
                          data-testid="pm-dashboard-docs-truncated"
                        >
                          {t("pm.home.docsTruncated", { dirs: data.dirsScanned })}
                        </p>
                      ) : null}
                    </>
                  )}
                </SourceBody>
              </Card>

              <Card
                testId="pm-dashboard-docs-requests"
                className="md:col-span-5"
                label={t("pm.home.docsRequests")}
                total={docRequests.data ? requestRows.length : null}
              >
                <SourceBody
                  source={docRequests}
                  onRetry={() => void loadDocRequests({ force: true })}
                  isEmpty={() => requestRows.length === 0}
                  emptyText={t("pm.home.docsRequestsEmpty")}
                >
                  {() => (
                    <>
                      {requestRows.map((row) => (
                        <RowButton
                          key={row.requestId}
                          testId={`pm-dashboard-doc-request-${row.requestId}`}
                          onClick={() =>
                            openDoc({
                              docId: row.docId,
                              path: row.path,
                              name: row.path.split("/").pop() ?? row.path,
                              updatedAt: row.createdAt,
                              ext: null,
                            })
                          }
                        >
                          <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                            {docPathLabel(row.path, docContainers)}
                          </span>
                        </RowButton>
                      ))}
                    </>
                  )}
                </SourceBody>
              </Card>
            </div>
          </Section>
        </div>
      </OverlayScrollbar>

      <RejectDialog
        open={rejecting !== null}
        taskTitle={rejectTitle}
        onCancel={() => setRejecting(null)}
        onConfirm={(reason) => {
          const id = rejecting;
          setRejecting(null);
          if (id) void review(id, false, reason);
        }}
      />
    </main>
  );
}

/** token 数字的可读化：避免 `1234567` 撑破卡片。 */
function formatTokens(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return String(value);
}

/** 容器行 → 容器元数据；查不到就不画头像，不编默认色。 */
function containerProject(
  containers: ReadonlyArray<{ id: string; title: string; metadata: Record<string, unknown> }>,
  id: string,
) {
  return containers.find((container) => container.id === id) ?? null;
}
