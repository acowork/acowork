/**
 * ProjectsView — 顶级项目管理视图（T2-1 布局壳）。
 *
 * 对齐 UX 设计 §2.1/§3.1：左侧 ProjectSidebar（可拖动宽度，默认 240px）+ 右侧 ProjectBoard。
 * 职责：
 * - 进入视图时加载项目列表 + 健康检查
 * - 组合 Sidebar / Board / TaskEditDialog（任务的唯一表面：edit / create 两态）
 * - 三态：加载骨架 / 空状态（创建第一个项目）/ 错误 banner + 重试
 *
 * 注意：Desktop 无 react-router，路由由 AppLayout 的 NavView state 驱动；
 * 本项目内选中项由 usePmProjectStore.selected 维护。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useDragResize } from "../hooks/useDragResize";
import { SplitHandle } from "../components/common/SplitHandle";
import { CAPSULE_PANE_CN } from "../components/common/capsule";
import { cn } from "../lib/utils";
import { usePmProjectStore } from "../stores/pm/projectStore";
import { projectScope, sameScope, usePmBoardStore } from "../stores/pm/boardStore";
import { usePmTaskDetailStore } from "../stores/pm/taskDetailStore";
import { usePmHealthStore } from "../stores/pm/healthStore";
import { PmSidebar } from "./pm/PmSidebar";
import { ProjectBoard } from "./pm/ProjectBoard";
import { WorkflowView } from "./pm/WorkflowView";
import { MyTasksPane } from "./pm/MyTasksPane";
import { TaskEditDialog } from "./pm/TaskEditDialog";
import { ServiceOfflineBanner } from "./pm/ServiceOfflineBanner";
import { useTranslation } from "../i18n/useTranslation";
import { usePmWorkflowStore } from "../stores/pm/workflowStore";

export function ProjectsView({ hideSidebar = false }: { hideSidebar?: boolean } = {}) {
  const { t } = useTranslation();
  // 与聊天 AgentList 一致的左侧分栏宽度（可拖动 + localStorage 持久化）
  const sidebar = useDragResize({
    storageKey: "acowork-pm-list-width",
    defaultWidth: 240,
    minWidth: 160,
    maxWidth: 400,
  });
  const activePane = usePmWorkflowStore((s) => s.activePane);
  const projects = usePmProjectStore((s) => s.projects);
  const selected = usePmProjectStore((s) => s.selected);
  const loadingProjects = usePmProjectStore((s) => s.loading);
  const loadProjects = usePmProjectStore((s) => s.loadProjects);
  const projectsUpdatedAt = usePmProjectStore((s) => s.updatedAt);
  const projectError = usePmProjectStore((s) => s.error);
  const projectErrorStatus = usePmProjectStore((s) => s.errorStatus);

  const boardLoading = usePmBoardStore((s) => s.loading);
  const boardError = usePmBoardStore((s) => s.error);
  const boardScope = usePmBoardStore((s) => s.scope);
  const boardUpdatedAt = usePmBoardStore((s) => s.updatedAt);
  const loadTasks = usePmBoardStore((s) => s.loadTasks);
  const clearBoard = usePmBoardStore((s) => s.clear);

  // The dialog's open/closed state IS the store's frame stack — one source of
  // truth, so the board, the search deep link and the "add subtask" entry can
  // never disagree about what is on screen. The stack can hold more than one
  // box (a subtask opens on top of its parent), so the test is "is it empty".
  const dialogOpen = usePmTaskDetailStore((s) => s.frames.length > 0);
  const openTask = usePmTaskDetailStore((s) => s.openTask);
  const openCreate = usePmTaskDetailStore((s) => s.openCreate);
  const clearDetail = usePmTaskDetailStore((s) => s.clear);

  // T2-14：记录打开 Drawer 的触发元素，关闭后恢复焦点
  const lastTriggerRef = useRef<HTMLElement | null>(null);
  const handleOpenTask = useCallback(
    (taskId: string) => {
      lastTriggerRef.current = document.activeElement as HTMLElement | null;
      void openTask(taskId);
    },
    [openTask],
  );
  const handleCloseDetail = useCallback(() => {
    clearDetail();
    // 等 Drawer 卸载后再恢复焦点；触发元素可能已卸载（如子树内点击），仅当仍在文档中才聚焦
    requestAnimationFrame(() => {
      const el = lastTriggerRef.current;
      if (el && el.isConnected) el.focus();
    });
  }, [clearDetail]);

  const checkHealth = usePmHealthStore((s) => s.check);

  // 进入视图：加载项目列表 + 健康检查
  useEffect(() => {
    loadProjects();
    checkHealth();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 冷启动时 Gateway 会先接受 `/api/pm/*`、PM 进程还在重建索引，于是首屏
  // 的第一次加载合法地拿到 503。这个状态以前直接落到空状态（「你有 0 个
  // 项目」），看起来像数据丢了。现在改成：先给可见的启动反馈，再按有上限
  // 的退避自动重试——就绪后自己出现，不需要用户反复点重试。
  //
  // 只对 503 和网络层失败重试；4xx 是真错误（如 401），重试没有意义。
  const bootAttempts = useRef(0);
  const [bootEverFailed, setBootEverFailed] = useState(false);

  useEffect(() => {
    if (projectError !== null) setBootEverFailed(true);
  }, [projectError]);

  useEffect(() => {
    const notReady =
      projectsUpdatedAt === null &&
      projectError !== null &&
      (projectErrorStatus === 503 || projectErrorStatus === null);
    if (!notReady) {
      bootAttempts.current = 0;
      return;
    }
    if (bootAttempts.current >= 15) return;
    // 1s → 2s → 4s → 8s（封顶），首次索引重建通常几秒内结束。
    const delay = Math.min(1000 * 2 ** Math.min(bootAttempts.current, 3), 8000);
    const timer = setTimeout(() => {
      bootAttempts.current += 1;
      // silent：不要把 `loading` 打开，否则骨架会被替换成空白。
      void loadProjects({ silent: true });
    }, delay);
    return () => clearTimeout(timer);
  }, [projectsUpdatedAt, projectError, projectErrorStatus, loadProjects]);

  // 健康轮询：启动 + 每 30s
  useEffect(() => {
    const timer = setInterval(() => checkHealth(), 30_000);
    return () => clearInterval(timer);
  }, [checkHealth]);

  // 选中项目变化 → 加载该看板任务（清空 Drawer）。
  //
  // `activePane` 也在依赖里：store 里同一时刻只装一份任务（boardStore 的
  // `scope`），「我的待办」把它换成 assignee 作用域，回到同一个项目时
  // `selected?.id` 没变 —— 少了这一条，项目看板会画出别人的待办。
  useEffect(() => {
    if (activePane !== "projects") return;
    if (selected) {
      loadTasks(selected.id, { silent: true });
    } else {
      clearBoard();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selected?.id, activePane]);

  const handleRetry = useCallback(() => {
    loadProjects({ silent: false });
    if (selected) loadTasks(selected.id, { silent: false });
    checkHealth();
  }, [loadProjects, loadTasks, selected, checkHealth]);

  // 首次加载态：还没有任何一次成功响应。
  //
  // 必须与「加载成功但确实没有项目」分开。旧实现把二者混在
  // `projects.length === 0 && !loadingProjects` 里，于是冷启动（PM 未就绪
  // → 503）和真正的空库走了同一条分支，用户看到的是「还没有项目」——
  // 既像卡死，又像数据丢失。
  //
  // 对比度也一并修了：骨架块原来是 `bg-surface`(#27272a) 压在
  // `bg-page-bg`(#131316) 上，约 1.25:1，深色主题下几乎不可见，再叠
  // `animate-pulse` 的 50% 透明度就是「什么都没发生」。现在用
  // `surface-strong` + 明确的 spinner 与文案。
  if (projectsUpdatedAt === null) {
    return (
      <div className={cn("flex h-full overflow-hidden", hideSidebar ? "min-w-0 flex-1" : "w-full")}>
        {!hideSidebar && (
          <div
            className={cn(CAPSULE_PANE_CN, "shrink-0 space-y-2 bg-nav-surface p-3")}
            style={{ width: sidebar.width }}
          >
            {[0, 1, 2, 3, 4].map((i) => (
              <div
                key={i}
                className="h-9 animate-pulse rounded-md bg-surface-strong/60"
              />
            ))}
          </div>
        )}
        <div
          className={cn(
            CAPSULE_PANE_CN,
            "flex min-w-0 flex-1 flex-col items-center justify-center gap-3 bg-page-bg p-6",
          )}
        >
          <span
            aria-hidden
            className="h-7 w-7 animate-spin rounded-full border-2 border-surface-strong border-t-[var(--color-accent)]"
          />
          <p role="status" className="text-sm font-medium text-text-secondary">
            {bootEverFailed ? t("pm.bootingTitle") : t("pm.loadingProjects")}
          </p>
          {bootEverFailed && (
            <>
              <p className="max-w-sm text-center text-xs leading-relaxed text-text-tertiary">
                {t("pm.bootingDesc")}
              </p>
              <button
                type="button"
                onClick={handleRetry}
                className="rounded-md bg-btn-solid px-3 py-1 text-xs font-medium text-white hover:bg-btn-solid-hover"
              >
                {t("common.retry")}
              </button>
            </>
          )}
        </div>
      </div>
    );
  }

  // 左侧胶囊内嵌「项目 / 工作流」两条 banner（同一滚动区，默认都展开）；
  // 顶栏不占整行，外壳始终是「左列表 + 右内容」，只换右 pane 的数据源。
  const leftSidebar = <PmSidebar width={sidebar.width} />;

  const rightPane =
    activePane === "todoProjects" || activePane === "todoWorkflows" ? (
      <MyTasksPane
        kind={activePane === "todoWorkflows" ? "workflow" : "project"}
        onOpenTask={handleOpenTask}
      />
    ) : activePane === "workflows" ? (
      <WorkflowView />
    ) : projects.length === 0 && !loadingProjects ? (
      // 空状态：还没有项目 → 鼓励创建。左侧 Sidebar 仍渲染，让 "+" 可见可点。
      <main
        className={cn(
          CAPSULE_PANE_CN,
          "min-w-0 flex-1 items-center justify-center bg-page-bg",
        )}
      >
        <div className="flex flex-col items-center justify-center gap-4 p-8">
          <div className="flex h-16 w-16 items-center justify-center rounded-full bg-surface text-3xl">
            📋
          </div>
          <h2 className="text-base font-semibold text-text-secondary ">
            {t("pm.emptyTitle")}
          </h2>
          <p className="max-w-sm text-center text-xs text-text-tertiary ">
            {t("pm.emptyDesc")}
          </p>
          <button
            type="button"
            className="rounded-md bg-btn-solid px-4 py-1.5 text-xs font-medium text-white hover:bg-btn-solid-hover hover:ring-2 hover:ring-inset hover:ring-[var(--color-accent)]/70 disabled:opacity-50"
            onClick={() => usePmProjectStore.getState().openCreate()}
          >
            {t("pm.newProject")}
          </button>
        </div>
      </main>
    ) : (
      <ProjectBoard
        project={selected}
        // `loadTasks` is called with `silent: true` on project switch, so
        // `boardLoading` is false and the board's own skeleton (which keys
        // off this prop) never renders — the switch looked like a freeze
        // while 500 KB of tasks came back. Treat "no successful load for
        // this project yet" as loading.
        loading={
          boardLoading ||
          (selected !== null &&
            (!sameScope(boardScope, projectScope(selected.id)) ||
              boardUpdatedAt === null))
        }
        error={boardError}
        onRetry={handleRetry}
        onOpenTask={handleOpenTask}
        onNewTask={() => {
          if (selected) openCreate({ projectId: selected.id });
        }}
      />
    );

  return (
    <div className={cn("flex h-full flex-col overflow-hidden", hideSidebar ? "min-w-0 flex-1" : "w-full")}>
      <ServiceOfflineBanner />
      <div className="flex min-h-0 flex-1">
        {!hideSidebar && (
          <>
            {leftSidebar}
            <SplitHandle
              onMouseDown={sidebar.onHandleMouseDown}
              ariaLabel={t("appLayout.ariaLabelResizeSidebar")}
            />
          </>
        )}
        {rightPane}
      </div>
      {/* The one task surface: the create/edit box, now also holding
          attachments / subtasks / delete. Centered dialog like the rest of the
          app; pm's 40px right rail belongs to the project settings panel
          (PmSettingsPanel), not to tasks. */}
      {dialogOpen && <TaskEditDialog onClose={handleCloseDetail} />}
    </div>
  );
}

// 辅助：避免 useMemo 未使用告警（boardLoading 在骨架/空态外用于 ProjectBoard）
export const _projectsViewHooks = { useMemo };
