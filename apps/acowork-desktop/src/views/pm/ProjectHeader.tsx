/**
 * ProjectHeader — 项目头部（T2-4）。
 *
 * 对齐 UX 设计 §3.2：
 * - 标题 inline-edit（点击 → input，blur/Enter 保存）
 * - 描述单行展示，hover 编辑（点击展开为 textarea）
 * - 统计（总任务 / 进行中 / 待审核 / 已完成）与卡片 / 列表视图切换
 *   —— 两块由 `TaskPaneChrome` 提供，「我的待办」头部共用同一份
 * - [+ 新建任务] 按钮
 *
 * 视图切换刻意**不受离线门控**：列表视图是纯读的，PM 服务不可用时看数据
 * 反而更有用。这里只负责渲染与上抛意图，metadata 落盘与失败回滚都在
 * `ProjectBoard`（它同时持有看板与列表两种视图的挂载点）。写操作（新建
 * 任务）仍按 `healthy === false` 置灰，与看板一致。
 *
 * 成员管理与删除项目已从头部退出：它们迁入右侧 `PmSettingsPanel`，
 * 由头部设置齿轮展开/收起（对齐 Docs / Workflow 同一语义）。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { Pencil } from "lucide-react";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmHealthStore } from "../../stores/pm/healthStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { showToast } from "../../components/common/ToastProvider";
import { ProjectAvatar } from "../../components/common/ProjectAvatar";
import { Tooltip } from "../../components/common/Tooltip";
import {
  FilledSettingsIcon,
  OutlineSettingsIcon,
} from "../../components/common/SettingsIcon";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { TaskStats, TaskViewSwitch } from "./TaskPaneChrome";
import type { PmViewMode } from "../../lib/pm-view-settings";
import type { PmProject } from "../../lib/pm-types";

interface ProjectHeaderProps {
  project: PmProject;
  onNewTask: () => void;
  /** 当前任务视图（`metadata.pmView` 解析而来），由 `ProjectBoard` 持有。 */
  view: PmViewMode;
  /** 用户点击切换 → 上抛意图；写 metadata 与回滚在 `ProjectBoard`。 */
  onViewChange: (view: PmViewMode) => void;
}

export function ProjectHeader({
  project,
  onNewTask,
  view,
  onViewChange,
}: ProjectHeaderProps) {
  const { t } = useTranslation();
  const updateProjectMeta = usePmProjectStore((s) => s.updateProjectMeta);
  const healthy = usePmHealthStore((s) => s.healthy);
  const offline = healthy === false;
  // Settings panel toggle — gear (not the generic right-pane glyph).
  const pmPanelOpen = useLayoutStore((s) => s.pmPanelOpen);
  const setPmPanelOpen = useLayoutStore((s) => s.setPmPanelOpen);

  const [editingTitle, setEditingTitle] = useState(false);
  const [titleDraft, setTitleDraft] = useState(project.title);
  const [editingDesc, setEditingDesc] = useState(false);
  const [descDraft, setDescDraft] = useState(project.description);
  const titleInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (editingTitle) titleInputRef.current?.focus();
  }, [editingTitle]);

  const saveTitle = useCallback(async () => {
    const trimmed = titleDraft.trim();
    setEditingTitle(false);
    if (!trimmed || trimmed === project.title) return;
    const ok = await updateProjectMeta(project.id, { title: trimmed });
    if (ok) {
      showToast({ type: "success", message: t("pm.projectUpdated") });
    }
  }, [titleDraft, project, updateProjectMeta, t]);

  const saveDesc = useCallback(async () => {
    setEditingDesc(false);
    if (descDraft === project.description) return;
    const ok = await updateProjectMeta(project.id, { description: descDraft });
    if (ok) {
      showToast({ type: "success", message: t("pm.projectUpdated") });
    }
  }, [descDraft, project, updateProjectMeta, t]);

  return (
    <header className="shrink-0 border-b border-black/[0.04] px-4 py-3 dark:border-white/[0.06]">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          {/* 标题 inline-edit（前置项目图标） */}
          <div className="flex items-center gap-2">
            <ProjectAvatar project={project} size={22} className="shrink-0" />
            {editingTitle ? (
            <input
              ref={titleInputRef}
              value={titleDraft}
              onChange={(e) => setTitleDraft(e.target.value)}
              onBlur={saveTitle}
              onKeyDown={(e) => {
                if (e.key === "Enter") saveTitle();
                if (e.key === "Escape") {
                  setTitleDraft(project.title);
                  setEditingTitle(false);
                }
              }}
              className="w-full rounded border border-input-border bg-input-bg px-2 py-0.5 text-base font-semibold text-text outline-none focus:border-[var(--color-accent)]"
              aria-label={t("pm.projectTitleEdit")}
            />
          ) : (
            <h2
              className="cursor-text text-base font-semibold text-text hover:text-text-tertiary "
              onClick={() => {
                setTitleDraft(project.title);
                setEditingTitle(true);
              }}
              title={t("pm.clickToEdit")}
              tabIndex={0}
              role="button"
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  setTitleDraft(project.title);
                  setEditingTitle(true);
                }
              }}
            >
              {project.title}
            </h2>
          )}
          </div>

          {/* 描述 hover 编辑 */}
          {editingDesc ? (
            <textarea
              value={descDraft}
              onChange={(e) => setDescDraft(e.target.value)}
              onBlur={saveDesc}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  setDescDraft(project.description);
                  setEditingDesc(false);
                }
              }}
              className="mt-1 w-full resize-y rounded border border-input-border bg-input-bg px-2 py-1 text-xs text-text-tertiary outline-none focus:border-[var(--color-accent)]"
              rows={2}
              aria-label={t("pm.projectDescEdit")}
            />
          ) : (
            /* 备注只读：整块点击进编辑太容易误触（一行字 + 它周围的空白全是点击区，
               进去之后还要点里面再点外面才能退出）。编辑入口收成行尾的一枚铅笔。 */
            <div className="mt-1 flex items-center gap-1">
              {/* 不加 `flex-1`：铅笔要跟在文字尾部，而不是被推到行尾 ——
                  备注只有一两个词时，中间那一大片空白会让它看起来像个孤零零的
                  控件。长备注靠 `min-w-0` + `line-clamp-1` 截断，铅笔仍在尾部。 */}
              <p className="min-w-0 line-clamp-1 text-xs text-text-tertiary">
                {project.description || (
                  <span className="italic opacity-60">{t("pm.noDescription")}</span>
                )}
              </p>
              <button
                type="button"
                onClick={() => {
                  setDescDraft(project.description);
                  setEditingDesc(true);
                }}
                aria-label={t("pm.projectDescEdit")}
                title={t("pm.projectDescEdit")}
                className="shrink-0 rounded p-0.5 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text dark:hover:bg-[var(--color-accent)]/15"
              >
                <Pencil className="h-3 w-3" aria-hidden />
              </button>
            </div>
          )}

          <TaskStats />
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <TaskViewSwitch view={view} onChange={onViewChange} />
          <button
            type="button"
            onClick={onNewTask}
            disabled={offline}
            className="btn-accent rounded-full px-3 py-1 text-xs font-medium disabled:cursor-not-allowed disabled:opacity-40"
          >
            + {t("pm.newTask")}
          </button>
          <Tooltip
            content={
              pmPanelOpen
                ? t("titleBar.collapseRightPanel")
                : t("pm.settingsPanel.title")
            }
            variant="plain"
          >
            <button
              type="button"
              data-testid="pm-settings-panel-toggle"
              aria-pressed={pmPanelOpen}
              aria-label={
                pmPanelOpen
                  ? t("titleBar.collapseRightPanel")
                  : t("pm.settingsPanel.title")
              }
              onClick={() => setPmPanelOpen((open) => !open)}
              className={cn(
                "flex h-7 w-7 items-center justify-center rounded text-text-tertiary transition-colors",
                "hover:bg-[var(--color-accent)]/10 hover:text-text-secondary",
                pmPanelOpen && "text-text-secondary",
              )}
            >
              {pmPanelOpen ? (
                <FilledSettingsIcon className="h-3.5 w-3.5" />
              ) : (
                <OutlineSettingsIcon className="h-3.5 w-3.5" />
              )}
            </button>
          </Tooltip>
        </div>
      </div>
    </header>
  );
}
