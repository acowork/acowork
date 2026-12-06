/**
 * PmDashboard — 工作台：五段 shelf（Me / Bots / Projects / Workflows / Docs）。
 *
 * 上一版是三张卡片（工作流 / 项目 / 待我审批）。这一版把"我该干什么、谁在干、
 * 压在哪、最近动了什么"拆成五段，每段 = 一个标题 + 一张卡，语法与 Apps 首页
 * 的 shelf 一致（标题行 + 卡片体）。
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
import { useFileEditorStore } from "../../stores/fileEditorStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useWorkingClockStore } from "../../stores/workingClockStore";
import { RejectDialog } from "./RejectDialog";
import { useSelfAccount } from "./pmMembers";

// ────────────────────────────────────────────────────────────────────────────
// 通用外壳
// ────────────────────────────────────────────────────────────────────────────

/** 一段：标题行（图标 + 名字 + 计数 + 口径）+ 卡片体。 */
function Section({
  icon,
  title,
  count,
  scope,
  testId,
  children,
}: {
  icon: React.ReactNode;
  title: string;
  /** 计数；`null` = 取不到（不画 0）。 */
  count: number | null;
  /** 口径标签（此刻 / 累计 / 今天）。 */
  scope?: string;
  testId: string;
  children: React.ReactNode;
}) {
  return (
    <section data-testid={testId} className="flex min-w-0 flex-col gap-2">
      <header className="flex items-center gap-2">
        <span className="shrink-0 text-text-tertiary" aria-hidden>
          {icon}
        </span>
        <h2 className="min-w-0 truncate text-xs font-medium text-text-primary">{title}</h2>
        <span className="shrink-0 text-10 tabular-nums text-text-tertiary">
          {count === null ? "—" : count}
        </span>
        {scope ? (
          <span className="ml-auto shrink-0 text-10 text-text-tertiary">{scope}</span>
        ) : null}
      </header>
      <div className="min-w-0">{children}</div>
    </section>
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
      <span className="shrink-0 tabular-nums text-text-primary">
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
 * 一张卡片：标题行（名字 + 计数）+ 内容。
 *
 * 一段里可以有 1..n 张 —— 「我的未完成」「等我审批」「本周完成」是三件事，
 * 塞进同一块灰底里会读成一件事的三种说法。卡面边界就是语义边界。
 */
function Card({
  label,
  total,
  testId,
  emphasis = false,
  children,
}: {
  /** 卡片标题；有一段已经有段标题时省略。 */
  label?: string;
  /** 标题右侧的计数；`null` = 取不到（不画 0）。 */
  total?: number | null;
  testId: string;
  /** 让计数成为卡片主角（统计卡：一个数字就是全部内容）。 */
  emphasis?: boolean;
  children: React.ReactNode;
}) {
  return (
    <div
      data-testid={testId}
      className={cn(cardSurface, "flex min-w-0 flex-col p-3")}
    >
      {label ? (
        <header className="mb-2 flex items-baseline gap-2">
          <span className="min-w-0 truncate text-11 font-medium text-text-secondary">
            {label}
          </span>
          {total === undefined ? null : (
            <span
              className={cn(
                "shrink-0 font-semibold tabular-nums text-text-primary",
                emphasis ? "text-xl leading-none" : "text-sm",
              )}
            >
              {total === null ? "—" : total}
            </span>
          )}
        </header>
      ) : null}
      <div className="flex min-w-0 flex-col gap-0.5">{children}</div>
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
   * 文档路径里的容器目录是**项目 id**（`项目管理/p-66e68d1a/…`）。首屏七行路径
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
  const openWorkflow = useCallback(
    (id: string) => {
      selectWorkflow(id);
      setActivePane("workflows");
    },
    [selectWorkflow, setActivePane],
  );
  /** 文档走唯一的入口 `openDocEntry`，再把人送到文档视图（工作台不内嵌编辑器）。 */
  const openDoc = useCallback((row: DocRow) => {
    useFileEditorStore.getState().openDocEntry({
      docId: row.docId,
      path: row.path,
      name: row.name,
      ext: row.ext,
    });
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
            count={myTasks.state === "ok" && openTasks ? openTasks.total : null}
            scope={t("pm.home.scopeLive")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-3">
              <Card
                testId="pm-dashboard-me-open"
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
                label={t("pm.approvals")}
                total={approvals.state === "ok" ? approvalList.length : null}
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
                emphasis
                label={t(
                  statsWindow === "month"
                    ? "pm.home.doneThisMonth"
                    : statsWindow === "all"
                      ? "pm.home.doneAllTime"
                      : "pm.home.doneThisWeek",
                )}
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
                        label={t("pm.home.submittedInWindow")}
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
            count={workingCount}
            scope={t("pm.home.scopeLive")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-2">
              {/* NOW: who is working, and for how long. */}
              <Card
                testId="pm-dashboard-bots-live"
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
                        <span className="shrink-0 text-10 text-[var(--color-accent)]">
                          {workingLabel(row.workingSince)}
                        </span>
                      </div>
                    ))
                )}
              </Card>

              {/* HISTORY: this week's working time + all-time tokens. Two
                  different measurement scopes, each labelled at its number. */}
              <Card testId="pm-dashboard-bots-stats" label={t("pm.home.botsHistory")}>
                {botRows.length === 0 ? (
                  <EmptyLine text={t("pm.home.botsEmpty")} />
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
                          className="shrink-0 text-10 tabular-nums text-text-secondary"
                          data-testid={`pm-dashboard-bot-worked-${row.instanceId}`}
                        >
                          {row.workedMs.state === "ok"
                            ? t("pm.home.workedWeek", {
                                duration: durationLabel(row.workedMs.data ?? 0),
                              })
                            : "—"}
                        </span>
                        <span
                          className="shrink-0 text-10 tabular-nums text-text-tertiary"
                          data-testid={`pm-dashboard-bot-tokens-${row.instanceId}`}
                        >
                          {row.tokens.state === "ok"
                            ? formatTokens(row.tokens.data ?? 0)
                            : "—"}
                        </span>
                      </div>
                    ))}
                    <p className="flex flex-wrap items-center gap-x-2 px-2 pt-1 text-10 text-text-tertiary">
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
                    </p>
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
            count={running ? running.projects.length : null}
            scope={t("pm.home.scopeLive")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-2">
              {/* NOW: which containers have work in flight. */}
              <Card testId="pm-dashboard-projects-card">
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
                        <span className="shrink-0 text-10 tabular-nums text-text-tertiary">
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
                label={t("pm.home.projectsHistory")}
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
                          <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                            {container.title ?? t("pm.home.unknownContainer")}
                          </span>
                          {container.window !== null && container.window.rejected > 0 ? (
                            <span
                              className="shrink-0 text-10 tabular-nums text-text-tertiary"
                              data-testid={`pm-dashboard-projects-stats-rejected-${container.id}`}
                            >
                              {t("pm.home.statRejected", { count: container.window.rejected })}
                            </span>
                          ) : null}
                          <span
                            className="shrink-0 text-10 tabular-nums text-text-secondary"
                            data-testid={`pm-dashboard-projects-stats-done-${container.id}`}
                          >
                            {container.window === null
                              ? "—"
                              : t("pm.home.statDone", { count: container.window.done })}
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
            count={running ? running.workflows.length : null}
            scope={t("pm.home.scopeLive")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-2">
              {/* NOW: which containers have work in flight. */}
              <Card testId="pm-dashboard-workflows-card">
                <SourceBody
                  source={inProgress}
                  onRetry={() => void loadInProgress({ force: true })}
                  isEmpty={(data) => groupInProgress(data, names).workflows.length === 0}
                  emptyText={t("pm.home.workflowsEmpty")}
                >
                  {(data) =>
                    groupInProgress(data, names).workflows.map((container) => (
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
                        <span className="shrink-0 text-10 tabular-nums text-text-tertiary">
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
                testId="pm-dashboard-workflows-stats"
                label={t("pm.home.workflowsHistory")}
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
                          <span className="min-w-0 flex-1 truncate text-xs text-text-primary">
                            {container.title ?? t("pm.home.unknownContainer")}
                          </span>
                          {container.window !== null && container.window.rejected > 0 ? (
                            <span
                              className="shrink-0 text-10 tabular-nums text-text-tertiary"
                              data-testid={`pm-dashboard-workflows-stats-rejected-${container.id}`}
                            >
                              {t("pm.home.statRejected", { count: container.window.rejected })}
                            </span>
                          ) : null}
                          <span
                            className="shrink-0 text-10 tabular-nums text-text-secondary"
                            data-testid={`pm-dashboard-workflows-stats-done-${container.id}`}
                          >
                            {container.window === null
                              ? "—"
                              : t("pm.home.statDone", { count: container.window.done })}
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
            count={recentDocs.data ? docRows.length : null}
            scope={t("pm.home.scopeToday")}
          >
            <div className="grid grid-cols-1 items-start gap-3 md:grid-cols-2">
              <Card
                testId="pm-dashboard-docs-today"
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
