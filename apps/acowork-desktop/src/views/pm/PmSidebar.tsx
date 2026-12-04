/**
 * PmSidebar — pm 视图左侧列表（项目 + 工作流，两条 banner）。
 *
 * 之前这里是「项目 | 工作流」两个 tab（`PmSegmentTabs`）：一次只能看到一
 * 类实体，切换靠点 tab，右侧面板跟着整块换。现在改成 chat 左侧列表的
 * 语法 —— **两条可折叠 banner，各带一组行**：
 *
 * - banner 的形状取自 chat 的 group band（`SIDEBAR_GROUP_BANNER_CN`：圆角
 *   band + `panel-block` 填充 + 1px 内缩，无描边），交互也取自同一处：
 *   chevron 旋转 90° 表示展开，`aria-expanded` 挂在真正的 `<button>` 上。
 * - 两条 banner **默认展开**（折叠是用户的动作，不是默认态）。
 * - **同一时刻只有一组处于焦点**：焦点 = 右侧面板跟着谁走（`activePane`），
 *   焦点组里的选中行高亮，另一组不高亮。两条 banner 仍然可以同时展开 ——
 *   展开与否是布局，焦点是导航，两件事分开管。
 * - 底部 `+` 的菜单语法照抄 chat 的 agent 列表（`AgentList` 的
 *   `add-menu`）：面板向上弹出（`bottom-full`）、`modal-surface` 面板、
 *   accent 洗色的行、点外面关闭。
 *
 * 为什么两组同屏而不是各占一个 tab：chat 的左侧就是「一台机器一条 band、
 * 账号一条 band」，全部共用一个滚动区；pm 的项目和工作流是同一类东西
 * （人挑一个容器进去干活），两条 band 上下排比 tab 切换少一次往返 ——
 * 看完项目想看工作流，不用先切视图。
 *
 * 右侧面板跟谁走：`activePane`（`workflowStore`）决定右 pane 是项目看板
 * 还是工作流画布；点哪一组里的行，就切到哪一组。这条状态本来叫
 * `segment`（"分段"），语义已经变了（不再是分段，而是「右 pane 看谁」），
 * 所以改名 `activePane`。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ChevronRight, FolderKanban, ListTodo, Plus, Search, Workflow } from "lucide-react";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { usePmHealthStore } from "../../stores/pm/healthStore";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { StyledInput } from "../../components/common/StyledInput";
import { DefaultIcon, ProjectAvatar } from "../../components/common/ProjectAvatar";
import { SidebarEntityRow } from "../../components/common/SidebarEntityRow";
import { showToast } from "../../components/common/ToastProvider";
import { SIDEBAR_GROUP_BANNER_CN } from "../../components/common/sidebarGroupBanner";
import { COUNT_BADGE_NEUTRAL_CN } from "../../components/common/sidebarCountBadge";
import { cn } from "../../lib/utils";
import { SIDEBAR_ROW_AVATAR_PX } from "../../lib/ui-styles";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { useTranslation } from "../../i18n/useTranslation";
import { ProjectCreateDialog } from "./ProjectCreateDialog";
import { WorkflowCreateDialog } from "./WorkflowCreateDialog";
import type { PmProject, PmWorkflow } from "../../lib/pm-types";

/**
 * 工作流状态 → 文案：走 `pm.workflowStatus_*`（与 `PmSettingsPanel` 的下拉
 * 同一条 key），locale 里没有的 status 退回原始值 —— 不硬编码任何一种语言。
 */
function workflowStatusLabel(t: (key: string) => string, status: string): string {
  const key = `pm.workflowStatus_${status}`;
  const label = t(key);
  return label === key ? status : label;
}

export function PmSidebar({ width }: { width?: number }) {
  const { t } = useTranslation();

  const projects = usePmProjectStore((s) => s.projects);
  const selectedProject = usePmProjectStore((s) => s.selected);
  const projectCounts = usePmProjectStore((s) => s.counts);
  const loadingProjects = usePmProjectStore((s) => s.loading);
  const selectProject = usePmProjectStore((s) => s.selectProject);
  const deleteProject = usePmProjectStore((s) => s.deleteProject);
  const projectCreating = usePmProjectStore((s) => s.creating);
  const openProjectCreate = usePmProjectStore((s) => s.openCreate);
  const closeProjectCreate = usePmProjectStore((s) => s.closeCreate);

  const workflows = usePmWorkflowStore((s) => s.workflows);
  const selectedWorkflow = usePmWorkflowStore((s) => s.selected);
  const workflowCounts = usePmWorkflowStore((s) => s.counts);
  const loadingWorkflows = usePmWorkflowStore((s) => s.loading);
  const workflowError = usePmWorkflowStore((s) => s.error);
  const selectWorkflow = usePmWorkflowStore((s) => s.selectWorkflow);
  const deleteWorkflow = usePmWorkflowStore((s) => s.deleteWorkflow);
  const workflowCreating = usePmWorkflowStore((s) => s.creating);
  const openWorkflowCreate = usePmWorkflowStore((s) => s.openCreate);
  const closeWorkflowCreate = usePmWorkflowStore((s) => s.closeCreate);
  const loadWorkflows = usePmWorkflowStore((s) => s.loadWorkflows);
  const setActivePane = usePmWorkflowStore((s) => s.setActivePane);

  const healthy = usePmHealthStore((s) => s.healthy);

  // 三条 band 默认展开（与 chat 的 group band 一致：折叠是用户的动作）。
  const [projectsCollapsed, setProjectsCollapsed] = useState(false);
  const [workflowsCollapsed, setWorkflowsCollapsed] = useState(false);
  const [todoCollapsed, setTodoCollapsed] = useState(false);

  // 「焦点」的唯一来源：右侧面板当前跟谁走。
  //
  // 两条 banner 可以同时展开（折叠是布局，不是导航），但**同时只能有一组
  // 处于焦点**：右侧面板只有一个，焦点组里的选中行高亮，另一组即使留着上
  // 一次的选中项也不高亮 —— 否则屏幕上会出现两个"当前选中"，跟 chat 里
  // 「agent 行与 group 行互斥选中」是同一条规则。
  //
  // 焦点不放在两个 store 的 `selected` 上：那是两组各自的历史选择，放两处
  // 就会出现两个真相。`activePane` 是唯一真相，选中行只是它的投影。
  const activePane = usePmWorkflowStore((s) => s.activePane);
  const projectsFocused = activePane === "projects";
  const workflowsFocused = activePane === "workflows";
  // 「我的待办」和另两组同一副骨架：band 折叠子行，子行决定右侧看谁。
  const todoFocused = activePane === "todoProjects" || activePane === "todoWorkflows";
  const TODO_ROWS = [
    { pane: "todoProjects", label: "pm.myTodoProjects", scope: "project" },
    { pane: "todoWorkflows", label: "pm.myTodoWorkflows", scope: "workflow" },
  ] as const;

  const [searchQuery, setSearchQuery] = useState("");
  const [deletingProject, setDeletingProject] = useState<PmProject | null>(null);
  const [deletingWorkflow, setDeletingWorkflow] = useState<PmWorkflow | null>(null);

  const [addMenuOpen, setAddMenuOpen] = useState(false);
  const addMenuRef = useRef<HTMLDivElement>(null);

  // 工作流现在和项目同屏，两组都得有数据。
  useEffect(() => {
    void loadWorkflows();
  }, [loadWorkflows]);

  // `+` 菜单：点外面 / Esc 关闭（与 chat 的 agent 列表同一套处理）。
  useEffect(() => {
    if (!addMenuOpen) return;
    const handler = (e: MouseEvent) => {
      if (addMenuRef.current && !addMenuRef.current.contains(e.target as Node)) {
        setAddMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setAddMenuOpen(false);
    };
    document.addEventListener("mousedown", handler);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", handler);
      document.removeEventListener("keydown", onKey);
    };
  }, [addMenuOpen]);

  const handleDeleteProject = useCallback(async () => {
    if (!deletingProject) return;
    const ok = await deleteProject(deletingProject.id);
    setDeletingProject(null);
    if (ok) showToast({ type: "success", message: t("pm.projectDeleted") });
  }, [deletingProject, deleteProject, t]);

  const handleDeleteWorkflow = useCallback(async () => {
    if (!deletingWorkflow) return;
    const ok = await deleteWorkflow(deletingWorkflow.id);
    setDeletingWorkflow(null);
    if (ok) showToast({ type: "success", message: t("pm.workflowDeleted") });
  }, [deletingWorkflow, deleteWorkflow, t]);

  // 一个搜索框管两组：每组各自过滤，空组显示「无匹配」而不是空列表。
  const filteredProjects = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return projects;
    return projects.filter((p) => p.title.toLowerCase().includes(q));
  }, [projects, searchQuery]);

  const filteredWorkflows = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return workflows;
    return workflows.filter(
      (w) =>
        w.title.toLowerCase().includes(q) ||
        (w.description || "").toLowerCase().includes(q),
    );
  }, [workflows, searchQuery]);

  const openProject = useCallback(
    (id: string) => {
      setActivePane("projects");
      selectProject(id);
    },
    [setActivePane, selectProject],
  );

  const openWorkflow = useCallback(
    (id: string) => {
      setActivePane("workflows");
      selectWorkflow(id);
    },
    [setActivePane, selectWorkflow],
  );

  return (
    <aside
      className={cn(CAPSULE_PANE_CN, "flex h-full shrink-0 flex-col bg-nav-surface text-xs")}
      style={{ width: width ?? 240 }}
    >
      {/* 搜索框 —— 与其它列表胶囊同款（`--ui-list-header-h` + `border-b`）。 */}
      <div className="flex min-h-[var(--ui-list-header-h)] shrink-0 items-center border-b border-border-divider px-3">
        <div className="relative min-w-0 flex-1">
          <Search className="absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-text-tertiary" />
          <StyledInput
            type="text"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder={t("pm.searchPlaceholderAll")}
            aria-label={t("pm.searchPlaceholderAll")}
            className="rounded-md bg-input-bg py-1.5 pl-7 pr-2"
          />
        </div>
      </div>

      <OverlayScrollbar fill="flex" className="px-1.5 py-1">
        {/* ── 我的待办 band ───────────────────────────────────────
            与另两条 band 同一副骨架：band 只负责折叠，子行才是导航 ——
            「项目任务」和「工作流任务」是两类不同的容器，各自一块四列看板
            （不是一块里混着两种来源：同一个列表里放两个语义不同的行本身
            就已说明它们分开看）。 */}
        <div className={SIDEBAR_GROUP_BANNER_CN}>
          <button
            type="button"
            onClick={() => setTodoCollapsed((c) => !c)}
            aria-expanded={!todoCollapsed}
            aria-label={t("pm.myTodo")}
            aria-describedby={todoFocused ? "pm-todo-focused-hint" : undefined}
            data-testid="pm-todo-banner"
            data-focused={todoFocused ? "true" : "false"}
            className={cn(
              "flex h-6 min-w-0 flex-1 items-center gap-1.5 px-3 text-left text-xs font-medium transition-colors duration-150",
              todoFocused
                ? "text-text-secondary"
                : "text-text-tertiary hover:text-text-secondary",
            )}
          >
            <ChevronRight
              className={cn(
                "h-3 w-3 shrink-0 transition-transform duration-150",
                !todoCollapsed && "rotate-90",
              )}
            />
            <ListTodo className="h-3 w-3 shrink-0 opacity-70" aria-hidden />
            <span className="truncate">{t("pm.myTodo")}</span>
          </button>
          {todoFocused && (
            <span id="pm-todo-focused-hint" className="sr-only">
              {t("pm.focusedPaneHint")}
            </span>
          )}
        </div>

        {!todoCollapsed &&
          TODO_ROWS.map((row) => {
            const active = activePane === row.pane;
            return (
              <SidebarEntityRow
                key={row.pane}
                selected={active}
                onClick={() => setActivePane(row.pane)}
                ariaCurrent={active ? "page" : undefined}
                testId={`pm-todo-row-${row.pane}`}
                avatar={
                  // 图标与"项目行 / 工作流行"的图标同源：项目用默认项目图标、
                  // 工作流用默认工作流图标（`ProjectAvatar` 的兜底那一张是同一
                  // 张 artwork）。不另画一套 lucide 字形 —— 同一个东西在列表里
                  // 不该有两种长相。
                  <DefaultIcon
                    scope={row.scope}
                    size={SIDEBAR_ROW_AVATAR_PX}
                    className="shrink-0"
                  />
                }
                title={t(row.label)}
              />
            );
          })}

        {/* ── 项目 band ─────────────────────────────────────────── */}
        <div className={SIDEBAR_GROUP_BANNER_CN}>
          <button
            type="button"
            onClick={() => setProjectsCollapsed((c) => !c)}
            aria-expanded={!projectsCollapsed}
            aria-label={t("pm.projects")}
            aria-describedby={projectsFocused ? "pm-projects-focused-hint" : undefined}
            data-testid="pm-project-banner"
            data-focused={projectsFocused ? "true" : "false"}
            className={cn(
              "flex h-6 min-w-0 flex-1 items-center gap-1.5 px-3 text-left text-xs font-medium transition-colors duration-150",
              // 焦点组亮一档：右侧面板跟着它走，这一眼得看出来。
              projectsFocused
                ? "text-text-secondary"
                : "text-text-tertiary hover:text-text-secondary",
            )}
          >
            <ChevronRight
              className={cn(
                "h-3 w-3 shrink-0 transition-transform duration-150",
                !projectsCollapsed && "rotate-90",
              )}
            />
            <FolderKanban className="h-3 w-3 shrink-0 opacity-70" aria-hidden />
            <span className="truncate">{t("pm.projects")}</span>
            <span className={cn("ml-auto", COUNT_BADGE_NEUTRAL_CN)}>
              {projects.length}
            </span>
          </button>
          {/* 焦点是"右 pane 跟谁走"，不是"集合里的当前项" —— 不能借
              `aria-current`（行上的 `aria-current="page"` 已经是那个语义，
              两个 current 只会让读屏念出两个"当前"）。把状态放在一句描述
              里，视觉上隐藏，读屏跟着 banner 一起念出来。 */}
          {projectsFocused && (
            <span id="pm-projects-focused-hint" className="sr-only">
              {t("pm.focusedPaneHint")}
            </span>
          )}
        </div>

        {!projectsCollapsed && (
          <>
            {filteredProjects.map((p) => {
              const active = projectsFocused && selectedProject?.id === p.id;
              const c = projectCounts[p.id] ?? { total: 0, submitted: 0 };
              return (
                <SidebarEntityRow
                  key={p.id}
                  selected={active}
                  onClick={() => openProject(p.id)}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    setDeletingProject(p);
                  }}
                  ariaCurrent={active ? "page" : undefined}
                  testId={`pm-project-row-${p.id}`}
                  avatar={
                    <ProjectAvatar
                      project={p}
                      size={SIDEBAR_ROW_AVATAR_PX}
                      className={active ? "ring-white/40" : undefined}
                    />
                  }
                  title={p.title}
                  meta={p.description}
                  trailing={
                    c.total > 0 ? (
                      <span className="flex shrink-0 items-center gap-1">
                        {c.submitted > 0 && (
                          <span
                            className={cn(
                              "rounded-full px-1.5 font-medium text-[length:var(--ui-text-meta)]",
                              active
                                ? "bg-white/20 text-white"
                                : "bg-warning-surface-hover text-warning-quiet",
                            )}
                          >
                            {c.submitted}
                          </span>
                        )}
                        <span
                          className={cn(
                            "rounded-full px-1.5 text-[length:var(--ui-text-meta)]",
                            active
                              ? "bg-white/20 text-white"
                              : "bg-surface text-text-tertiary group-hover:bg-surface-hover",
                          )}
                        >
                          {c.total}
                        </span>
                      </span>
                    ) : null
                  }
                />
              );
            })}

            {loadingProjects && projects.length === 0 && (
              <div className="px-3 py-2 text-text-tertiary">
                {t("common.loading")}
              </div>
            )}

            {!loadingProjects && filteredProjects.length === 0 && (
              <div className="px-3 py-2 text-text-tertiary">
                {searchQuery.trim()
                  ? t("pm.noMatchingProjects")
                  : t("pm.noProjectsYet")}
              </div>
            )}
          </>
        )}

        {/* ── 工作流 band ───────────────────────────────────────── */}
        <div className={cn(SIDEBAR_GROUP_BANNER_CN, "mt-1")}>
          <button
            type="button"
            onClick={() => setWorkflowsCollapsed((c) => !c)}
            aria-expanded={!workflowsCollapsed}
            aria-label={t("pm.workflows")}
            aria-describedby={workflowsFocused ? "pm-workflows-focused-hint" : undefined}
            data-testid="pm-workflow-banner"
            data-focused={workflowsFocused ? "true" : "false"}
            className={cn(
              "flex h-6 min-w-0 flex-1 items-center gap-1.5 px-3 text-left text-xs font-medium transition-colors duration-150",
              workflowsFocused
                ? "text-text-secondary"
                : "text-text-tertiary hover:text-text-secondary",
            )}
          >
            <ChevronRight
              className={cn(
                "h-3 w-3 shrink-0 transition-transform duration-150",
                !workflowsCollapsed && "rotate-90",
              )}
            />
            <Workflow className="h-3 w-3 shrink-0 opacity-70" aria-hidden />
            <span className="truncate">{t("pm.workflows")}</span>
            <span className={cn("ml-auto", COUNT_BADGE_NEUTRAL_CN)}>
              {workflows.length}
            </span>
          </button>
          {workflowsFocused && (
            <span id="pm-workflows-focused-hint" className="sr-only">
              {t("pm.focusedPaneHint")}
            </span>
          )}
        </div>

        {!workflowsCollapsed && (
          <>
            {filteredWorkflows.map((w) => {
              const active = workflowsFocused && selectedWorkflow?.id === w.id;
              const c = workflowCounts[w.id] ?? { total: 0, submitted: 0 };
              return (
                <SidebarEntityRow
                  key={w.id}
                  selected={active}
                  onClick={() => openWorkflow(w.id)}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    setDeletingWorkflow(w);
                  }}
                  ariaCurrent={active ? "page" : undefined}
                  testId={`pm-workflow-row-${w.id}`}
                  avatar={
                    <ProjectAvatar
                      project={w}
                      scope="workflow"
                      size={SIDEBAR_ROW_AVATAR_PX}
                      className={active ? "ring-white/40" : undefined}
                    />
                  }
                  title={w.title}
                  // 状态只占一个槽位：有任务计数时 trailing 显示计数，没有
                  // 计数时 trailing 显示状态；meta 行只说描述（没有描述就
                  // 空着，行高由 `SIDEBAR_ROW_META_MIN_HEIGHT` 保留）。
                  meta={w.description}
                  trailing={
                    c.total > 0 ? (
                      <span className="tabular-nums text-10 text-text-tertiary">
                        {c.total}
                      </span>
                    ) : (
                      <span className="text-10 text-text-tertiary">
                        {workflowStatusLabel(t, w.status)}
                      </span>
                    )
                  }
                />
              );
            })}

            {/* 加载中 / 加载失败：与项目组同一条规矩 —— 组里没数据时先报
                正在发生的事，而不是"还没有工作流"（PM 服务 503 时那句话
                既像空库又像数据丢失）。有旧数据时保持列表，不闪。 */}
            {loadingWorkflows && workflows.length === 0 && (
              <div className="px-3 py-2 text-text-tertiary">{t("common.loading")}</div>
            )}

            {!loadingWorkflows && workflowError && workflows.length === 0 && (
              <div className="flex items-center gap-2 px-3 py-2 text-text-tertiary">
                <span className="min-w-0 flex-1 truncate">
                  {t("pm.workflowsLoadFailed")}
                </span>
                <button
                  type="button"
                  onClick={() => void loadWorkflows()}
                  data-testid="pm-workflow-retry"
                  className="shrink-0 text-[var(--color-accent)] hover:underline"
                >
                  {t("common.retry")}
                </button>
              </div>
            )}

            {!loadingWorkflows &&
              !workflowError &&
              filteredWorkflows.length === 0 && (
                <div className="px-3 py-2 text-text-tertiary">
                  {searchQuery.trim()
                    ? t("pm.noMatchingWorkflows")
                    : t("pm.noWorkflowsYet")}
                </div>
              )}
          </>
        )}
      </OverlayScrollbar>

      {/* 离线时禁用写操作 —— 紧贴列表底部，但仍在 + 按钮上方 */}
      {healthy === false && (
        <div className="border-t border-border-divider px-3 py-2 text-10 text-text-tertiary">
          {t("pm.offlineReadonlyHint")}
        </div>
      )}

      {/* 底部 `+` —— 与 chat 的 agent 列表同款：整宽按钮 + 向上弹出的菜单。 */}
      <div ref={addMenuRef} className="relative p-1.5">
        <button
          type="button"
          onClick={() => setAddMenuOpen((v) => !v)}
          disabled={healthy === false}
          aria-haspopup="menu"
          aria-expanded={addMenuOpen}
          aria-label={t("pm.addMenuAria")}
          title={t("pm.addMenuAria")}
          className="flex w-full items-center justify-center rounded-md px-0 py-[var(--ui-btn-py)] text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 focus-visible:bg-nav-control disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-transparent"
        >
          <Plus className="h-3.5 w-3.5" />
        </button>

        {addMenuOpen && (
          <div
            role="menu"
            className="absolute bottom-full left-1 z-50 mb-1 w-max rounded-md border border-border-outer bg-modal-surface py-1 shadow-lg"
          >
            <button
              type="button"
              role="menuitem"
              data-testid="pm-add-menu-new-project"
              onClick={() => {
                setAddMenuOpen(false);
                // 入口即意图：从哪个菜单项进来，创建完成后右 pane 就该跟着
                // 那一组走 —— 否则新建的实体落地了却没有选中态，看起来像
                // "创建成功但什么都没发生"。
                setActivePane("projects");
                openProjectCreate();
              }}
              className="flex w-full items-center gap-2 px-3 py-1.5 text-xs text-text-secondary transition-colors hover:bg-[var(--color-accent)]/5 dark:hover:bg-[var(--color-accent)]/10"
            >
              <FolderKanban className="h-3.5 w-3.5" />
              {t("pm.newProject")}
            </button>
            <button
              type="button"
              role="menuitem"
              data-testid="pm-add-menu-new-workflow"
              onClick={() => {
                setAddMenuOpen(false);
                // Same rule as the project entry: the pane follows the intent.
                setActivePane("workflows");
                openWorkflowCreate();
              }}
              className="flex w-full items-center gap-2 border-t border-border-divider px-3 py-1.5 text-xs text-text-secondary transition-colors hover:bg-[var(--color-accent)]/5 dark:hover:bg-[var(--color-accent)]/10"
            >
              <Workflow className="h-3.5 w-3.5" />
              {t("pm.newWorkflow")}
            </button>
          </div>
        )}
      </div>

      {/* 新建项目（图标 / 描述 / 成员 / 群主一步到位） */}
      {projectCreating && <ProjectCreateDialog onClose={closeProjectCreate} />}

      {/* 新建工作流（标题 / 描述 / 图标 / 成员 / 群主一步到位） */}
      {workflowCreating && <WorkflowCreateDialog onClose={closeWorkflowCreate} />}

      {/* 删除确认 */}
      <ConfirmDialog
        open={!!deletingProject}
        title={t("pm.deleteProjectTitle")}
        message={`${t("pm.deleteProjectDesc")} "${deletingProject?.title ?? ""}"?`}
        confirmLabel={t("common.delete")}
        destructive
        onConfirm={handleDeleteProject}
        onCancel={() => setDeletingProject(null)}
      />
      <ConfirmDialog
        open={!!deletingWorkflow}
        title={t("pm.deleteWorkflowTitle")}
        message={t("pm.deleteWorkflowDesc", { name: deletingWorkflow?.title ?? "" })}
        confirmLabel={t("common.delete")}
        destructive
        onConfirm={handleDeleteWorkflow}
        onCancel={() => setDeletingWorkflow(null)}
      />
    </aside>
  );
}
