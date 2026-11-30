/**
 * PmSettingsPanel — pm 视图右侧设置面板（40px 齿轮轨唤出）。
 *
 * 布局镜像群聊的 `GroupMembersPanel`：capsule 外壳 + 左侧拖拽把手，
 * 宽度与 chat 右面板共享（AppLayout 的 rightWidth）。内容按功能分区
 * 卡片（`ListBox` + `ExpandableRow`，与 chat 右侧面板同一卡片语法），
 * 滚动条统一 `OverlayScrollbar`。全局设置仍走 SettingsPage nav 视图。
 *
 * `usePmWorkflowStore.activePane` 决定面板面向：
 * - `projects`：项目信息 / 显示设置 / 成员 / 删除
 * - `workflows`：工作流信息（含图标）/ 周期与状态 / 成员 / 删除
 *
 * 服务状态是一个全局动作，放在标题栏右上角的色点上（颜色是健康，点击重试），
 * 不跟每张设置卡片重复。
 *
 * 离线（healthy === false）时禁用全部写操作，与视图其余部分一致。
 */

import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { ExpandableRow, ListBox } from "../../components/common/list";
import { Dropdown } from "../../components/common/Dropdown";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";
import { ProjectIconPicker } from "../../components/common/ProjectIconPicker";
import { parseProjectIcon, type ProjectIconRef } from "../../lib/projectIcon";
import { withProjectIcon } from "../../lib/pm-icon-settings";
import {
  BOARD_PAGE_SIZE_OPTIONS,
  parseBoardPageSize,
  withBoardPageSize,
} from "../../lib/pm-board-settings";
import { showToast } from "../../components/common/ToastProvider";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { usePmHealthStore } from "../../stores/pm/healthStore";
import { MemberManagerSection } from "./MemberManagerDialog";
import { canGovernContainer, useSelfAccount } from "./pmMembers";
import { isoToLocalDateTime, localDateTimeToIso } from "./useTaskForm";
import { nowDateTimeField } from "../../components/common/calendarGrid";
import type {
  PmProject,
  PmWorkflow,
  PmWorkflowSchedule,
  WorkflowPeriod,
  WorkflowStatus,
} from "../../lib/pm-types";

interface PmSettingsPanelProps {
  width: number;
  onResizeStart?: (e: React.MouseEvent) => void;
  onClose: () => void;
  /** Rendered inside the hover drawer: the drawer owns the geometry, so the
   *  panel fills it instead of bringing its own gutter and resize handle
   *  (see `RightPanelDrawer.tsx`). */
  overlay?: boolean;
}

const WORKFLOW_PERIODS: WorkflowPeriod[] = ["once", "hourly", "daily", "weekly"];
const WORKFLOW_STATUSES: WorkflowStatus[] = ["draft", "active", "paused"];

export function PmSettingsPanel({ width, onResizeStart, onClose, overlay = false }: PmSettingsPanelProps) {
  const { t } = useTranslation();
  const activePane = usePmWorkflowStore((s) => s.activePane);
  const project = usePmProjectStore((s) => s.selected);
  const workflow = usePmWorkflowStore((s) => s.selected);
  const self = useSelfAccount();

  const isWorkflow = activePane === "workflows";
  const container = isWorkflow ? workflow : project;
  // The backend gates every mutation on owner-or-admin (PM's
  // `require_governance`); mirror it so a plain member gets no affordance the
  // server would refuse. The roster half is gated inside `MemberManagerSection`
  // (shared with the group-chat dialog), so it is not repeated here.
  const canGovern = canGovernContainer(container, self);

  return (
    <div
      className={cn("relative flex shrink-0 flex-col", overlay ? "h-full w-full" : "ml-1")}
      style={overlay ? undefined : { width }}
    >
      {!overlay && onResizeStart && (
        <div
          className="group absolute -left-1 top-0 bottom-0 z-10 w-1 cursor-col-resize"
          onMouseDown={onResizeStart}
        >
          <div className="absolute inset-y-0 left-0 w-1 rounded-full transition-colors group-hover:bg-[var(--color-accent)]/30 group-active:bg-[var(--color-accent)]/60" />
        </div>
      )}

      <div className={cn(CAPSULE_PANE_CN, "flex-1 bg-right-panel")}>
        {/* Header — 与 GroupMembersPanel 同一 line-box 高度契约，发丝线
            与中间内容列的头部横线对齐。 */}
        <div className="flex min-h-[var(--ui-list-header-h)] shrink-0 items-center justify-between border-b border-border-divider px-[var(--tab-px)] text-[length:var(--tab-font-size)] font-medium leading-[var(--tab-line-height)] text-text-tertiary">
          <span>
            {isWorkflow ? t("pm.settingsPanel.workflowTitle") : t("pm.settingsPanel.title")}
          </span>
          <div className="flex items-center gap-0.5">
            <ServiceStatusButton />
            {/* The close affordance belongs to a pinned panel. In the hover
                drawer the dismissal contract is "move the pointer away", and a
                × that dismissed on click would immediately re-open under the
                still-inside pointer — so there is no × to offer. */}
            {!overlay && (
              <button
                type="button"
                onClick={onClose}
                aria-label={t("common.close")}
                className="rounded px-1.5 text-sm text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary dark:hover:bg-[var(--color-accent)]/15"
              >
                ×
              </button>
            )}
          </div>
        </div>

        {!container ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center">
            <p className="text-xs text-text-tertiary">
              {isWorkflow ? t("pm.settingsPanel.noWorkflow") : t("pm.settingsPanel.noProject")}
            </p>
          </div>
        ) : (
          <OverlayScrollbar fill="flex" className="p-3">
            <div className="space-y-2">
              {isWorkflow && workflow ? (
                <>
                  <SettingsCard title={t("pm.settingsPanel.workflowInfo")}>
                    <WorkflowInfoSection workflow={workflow} canGovern={canGovern} />
                  </SettingsCard>
                  <SettingsCard title={t("pm.settingsPanel.workflowSchedule")}>
                    <WorkflowScheduleSection workflow={workflow} canGovern={canGovern} />
                  </SettingsCard>
                  <SettingsCard title={t("pm.settingsPanel.members")}>
                    <MemberManagerSection kind="workflow" container={workflow} />
                  </SettingsCard>
                  {canGovern && (
                    <SettingsCard title={t("pm.settingsPanel.workflowActions")}>
                      <WorkflowActionsSection workflow={workflow} />
                    </SettingsCard>
                  )}
                </>
              ) : project ? (
                <>
                  <SettingsCard title={t("pm.settingsPanel.info")}>
                    <ProjectInfoSection project={project} canGovern={canGovern} />
                  </SettingsCard>
                  <SettingsCard title={t("pm.settingsPanel.display")}>
                    <DisplaySettingsSection project={project} canGovern={canGovern} />
                  </SettingsCard>
                  <SettingsCard title={t("pm.settingsPanel.members")}>
                    <MemberManagerSection kind="project" container={project} />
                  </SettingsCard>
                  {canGovern && (
                    <SettingsCard title={t("pm.settingsPanel.actions")}>
                      <ProjectActionsSection project={project} />
                    </SettingsCard>
                  )}
                </>
              ) : null}
            </div>
          </OverlayScrollbar>
        )}
      </div>
    </div>
  );
}

/** 统一卡片外壳：ListBox + 默认展开的 ExpandableRow（与 DocSettingsPanel 同一语法）。 */
function SettingsCard({
  title,
  children,
}: {
  title: string;
  children: React.ReactNode;
}) {
  const [open, setOpen] = useState(true);
  return (
    <ListBox dividers={false}>
      <ExpandableRow
        open={open}
        onToggle={() => setOpen((v) => !v)}
        title={title}
        ariaLabel={title}
        bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3"
      >
        {children}
      </ExpandableRow>
    </ListBox>
  );
}

/** 项目信息 — 常驻输入框（名字 / 备注，失焦自动保存）+ 项目图标选择器。 */
function ProjectInfoSection({ project, canGovern }: { project: PmProject; canGovern: boolean }) {
  const { t } = useTranslation();
  const updateProjectMeta = usePmProjectStore((s) => s.updateProjectMeta);
  const healthy = usePmHealthStore((s) => s.healthy);
  // 非 owner/admin 走同一套禁用：后端 `require_governance` 会 403，输入框只读
  // 展示（项目名/备注本身是可见信息）。
  const blocked = healthy === false || !canGovern;

  // 输入框为本地草稿（受控）；失焦 / Enter 时与非空旧值比较后回写，避免
  // 无关 keystroke 打到 store。project 变化（切换选中）时用最新值重置草稿。
  const [titleDraft, setTitleDraft] = useState(project.title);
  const [descDraft, setDescDraft] = useState(project.description);
  useEffect(() => {
    setTitleDraft(project.title);
    setDescDraft(project.description);
  }, [project.id, project.title, project.description]);

  const saveTitle = useCallback(async () => {
    const trimmed = titleDraft.trim();
    if (!trimmed || trimmed === project.title) {
      setTitleDraft(project.title); // 空 / 未变 → 回退，不发请求
      return;
    }
    // 名字只发 { title }，绝不触碰 metadata（后端对 metadata 整体替换）。
    const ok = await updateProjectMeta(project.id, { title: trimmed });
    if (ok) showToast({ type: "success", message: t("pm.projectUpdated") });
    else setTitleDraft(project.title);
  }, [titleDraft, project, updateProjectMeta, t]);

  const saveDesc = useCallback(async () => {
    if (descDraft === project.description) return;
    const ok = await updateProjectMeta(project.id, { description: descDraft });
    if (ok) showToast({ type: "success", message: t("pm.projectUpdated") });
    else setDescDraft(project.description);
  }, [descDraft, project, updateProjectMeta, t]);

  // 图标：后端对 metadata 整体替换，故合并回写（`withProjectIcon`）。
  const currentIcon = parseProjectIcon(project.metadata);
  const saveIcon = useCallback(
    async (ref: ProjectIconRef | null) => {
      const ok = await updateProjectMeta(project.id, {
        metadata: withProjectIcon(project.metadata, ref),
      });
      if (ok) showToast({ type: "success", message: t("pm.iconUpdated") });
    },
    [project, updateProjectMeta, t],
  );

  return (
    <div className="space-y-2.5 text-xs">
      {/* 图标行（对标头像设置）：点击图标弹出选择器；旁边显示项目名 + ID */}
      <div className="flex items-center gap-4">
        <ProjectIconPicker
          mode="project"
          project={project}
          value={currentIcon}
          disabled={blocked}
          onChange={(ref) => void saveIcon(ref)}
        />
        <div className="min-w-0">
          <p className="truncate text-sm font-medium text-text">{project.title}</p>
          <p className="mt-0.5 truncate text-10 text-text-tertiary" title={project.id}>
            ID: {project.id}
          </p>
        </div>
      </div>

      {/* 名字：常驻单行输入，失焦 / Enter 保存 */}
      <div className="space-y-1">
        <label className="block text-xs font-medium text-text-secondary">{t("pm.projectName")}</label>
        <input
          value={titleDraft}
          disabled={blocked}
          onChange={(e) => setTitleDraft(e.target.value)}
          onBlur={saveTitle}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              (e.target as HTMLInputElement).blur();
            }
          }}
          className="w-full rounded border border-input-border bg-input-bg px-2 py-1 text-sm font-semibold text-text outline-none focus:border-[var(--color-accent)] disabled:cursor-not-allowed disabled:opacity-50"
          aria-label={t("pm.projectName")}
        />
      </div>

      {/* 备注：常驻多行输入，失焦保存 */}
      <div className="space-y-1">
        <label className="block text-xs font-medium text-text-secondary">{t("pm.projectRemark")}</label>
        <textarea
          value={descDraft}
          disabled={blocked}
          onChange={(e) => setDescDraft(e.target.value)}
          onBlur={saveDesc}
          className="w-full resize-y rounded border border-input-border bg-input-bg px-2 py-1 text-xs text-text-tertiary outline-none focus:border-[var(--color-accent)] disabled:cursor-not-allowed disabled:opacity-50"
          rows={3}
          placeholder={t("pm.noDescription")}
          aria-label={t("pm.projectRemark")}
        />
      </div>
    </div>
  );
}

/** 工作流信息 — 名字 / 备注 / 图标（与项目信息同形，走 workflowStore）。 */
function WorkflowInfoSection({
  workflow,
  canGovern,
}: {
  workflow: PmWorkflow;
  canGovern: boolean;
}) {
  const { t } = useTranslation();
  const updateWorkflowMeta = usePmWorkflowStore((s) => s.updateWorkflowMeta);
  const healthy = usePmHealthStore((s) => s.healthy);
  const blocked = healthy === false || !canGovern;

  const [titleDraft, setTitleDraft] = useState(workflow.title);
  const [descDraft, setDescDraft] = useState(workflow.description);
  useEffect(() => {
    setTitleDraft(workflow.title);
    setDescDraft(workflow.description);
  }, [workflow.id, workflow.title, workflow.description]);

  const saveTitle = useCallback(async () => {
    const trimmed = titleDraft.trim();
    if (!trimmed || trimmed === workflow.title) {
      setTitleDraft(workflow.title);
      return;
    }
    const ok = await updateWorkflowMeta(workflow.id, { title: trimmed });
    if (ok) showToast({ type: "success", message: t("pm.workflowUpdated") });
    else setTitleDraft(workflow.title);
  }, [titleDraft, workflow, updateWorkflowMeta, t]);

  const saveDesc = useCallback(async () => {
    if (descDraft === workflow.description) return;
    const ok = await updateWorkflowMeta(workflow.id, { description: descDraft });
    if (ok) showToast({ type: "success", message: t("pm.workflowUpdated") });
    else setDescDraft(workflow.description);
  }, [descDraft, workflow, updateWorkflowMeta, t]);

  const currentIcon = parseProjectIcon(workflow.metadata);
  const saveIcon = useCallback(
    async (ref: ProjectIconRef | null) => {
      const ok = await updateWorkflowMeta(workflow.id, {
        metadata: withProjectIcon(workflow.metadata, ref),
      });
      if (ok) showToast({ type: "success", message: t("pm.workflowIconUpdated") });
    },
    [workflow, updateWorkflowMeta, t],
  );

  return (
    <div className="space-y-2.5 text-xs">
      <div className="flex items-center gap-4">
        <ProjectIconPicker
          mode="workflow"
          workflow={workflow}
          value={currentIcon}
          disabled={blocked}
          onChange={(ref) => void saveIcon(ref)}
        />
        <div className="min-w-0">
          <p className="truncate text-sm font-medium text-text">{workflow.title}</p>
          <p className="mt-0.5 truncate text-10 text-text-tertiary" title={workflow.id}>
            ID: {workflow.id}
          </p>
        </div>
      </div>

      <div className="space-y-1">
        <label className="block text-xs font-medium text-text-secondary">{t("pm.projectName")}</label>
        <input
          value={titleDraft}
          disabled={blocked}
          onChange={(e) => setTitleDraft(e.target.value)}
          onBlur={saveTitle}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              (e.target as HTMLInputElement).blur();
            }
          }}
          className="w-full rounded border border-input-border bg-input-bg px-2 py-1 text-sm font-semibold text-text outline-none focus:border-[var(--color-accent)] disabled:cursor-not-allowed disabled:opacity-50"
          aria-label={t("pm.projectName")}
        />
      </div>

      <div className="space-y-1">
        <label className="block text-xs font-medium text-text-secondary">{t("pm.projectRemark")}</label>
        <textarea
          value={descDraft}
          disabled={blocked}
          onChange={(e) => setDescDraft(e.target.value)}
          onBlur={saveDesc}
          className="w-full resize-y rounded border border-input-border bg-input-bg px-2 py-1 text-xs text-text-tertiary outline-none focus:border-[var(--color-accent)] disabled:cursor-not-allowed disabled:opacity-50"
          rows={3}
          placeholder={t("pm.noDescription")}
          aria-label={t("pm.projectRemark")}
        />
      </div>
    </div>
  );
}

/**
 * 工作流周期 + 状态。保存走 `updateWorkflowMeta`；激活时服务端
 * `ensure_next_run_at` 会补齐 `schedule.next_run_at`。
 */
function WorkflowScheduleSection({
  workflow,
  canGovern,
}: {
  workflow: PmWorkflow;
  canGovern: boolean;
}) {
  const { t } = useTranslation();
  const updateWorkflowMeta = usePmWorkflowStore((s) => s.updateWorkflowMeta);
  const healthy = usePmHealthStore((s) => s.healthy);
  const blocked = healthy === false || !canGovern;

  const [period, setPeriod] = useState<WorkflowPeriod>(
    workflow.schedule?.period ?? "daily",
  );
  const [startAt, setStartAt] = useState(
    () => isoToLocalDateTime(workflow.schedule?.start_at) || nowDateTimeField(),
  );
  const [status, setStatus] = useState<WorkflowStatus>(workflow.status);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setPeriod(workflow.schedule?.period ?? "daily");
    setStartAt(isoToLocalDateTime(workflow.schedule?.start_at) || nowDateTimeField());
    setStatus(workflow.status);
  }, [workflow.id, workflow.schedule?.period, workflow.schedule?.start_at, workflow.status]);

  const handleSave = useCallback(async () => {
    const startIso = startAt ? localDateTimeToIso(startAt) : "";
    if (!startIso) {
      showToast({ type: "error", message: t("pm.workflowScheduleStartRequired") });
      return;
    }
    const schedule: PmWorkflowSchedule = {
      period,
      start_at: startIso,
      next_run_at: workflow.schedule?.next_run_at ?? null,
    };
    setSaving(true);
    const ok = await updateWorkflowMeta(workflow.id, { schedule, status });
    setSaving(false);
    if (ok) showToast({ type: "success", message: t("pm.workflowUpdated") });
  }, [period, startAt, status, workflow, updateWorkflowMeta, t]);

  return (
    <div className="space-y-2.5 text-xs">
      <div className="space-y-1">
        <label
          htmlFor="pm-workflow-status"
          className="block text-xs font-medium text-text-secondary"
        >
          {t("pm.workflowStatusLabel")}
        </label>
        <Dropdown
          id="pm-workflow-status"
          value={status}
          onChange={(v) => setStatus(v as WorkflowStatus)}
          disabled={blocked || saving}
          aria-label={t("pm.workflowStatusLabel")}
          options={WORKFLOW_STATUSES.map((s) => ({
            value: s,
            label: t(`pm.workflowStatus_${s}`),
          }))}
        />
      </div>

      <div className="space-y-1">
        <label
          htmlFor="pm-workflow-period"
          className="block text-xs font-medium text-text-secondary"
        >
          {t("pm.workflowPeriodLabel")}
        </label>
        <Dropdown
          id="pm-workflow-period"
          value={period}
          onChange={(v) => setPeriod(v as WorkflowPeriod)}
          disabled={blocked || saving}
          aria-label={t("pm.workflowPeriodLabel")}
          options={WORKFLOW_PERIODS.map((p) => ({
            value: p,
            label: t(`pm.workflowPeriod_${p}`),
          }))}
        />
      </div>

      <div className="space-y-1">
        <label
          htmlFor="pm-workflow-start-at"
          className="block text-xs font-medium text-text-secondary"
        >
          {t("pm.workflowStartAt")}
        </label>
        <input
          id="pm-workflow-start-at"
          type="datetime-local"
          value={startAt}
          disabled={blocked || saving}
          onChange={(e) => setStartAt(e.target.value)}
          className="w-full rounded border border-input-border bg-input-bg px-2 py-1 text-xs text-text outline-none focus:border-[var(--color-accent)] disabled:cursor-not-allowed disabled:opacity-50"
          aria-label={t("pm.workflowStartAt")}
        />
      </div>

      {workflow.schedule?.next_run_at && (
        <p className="text-10 text-text-tertiary">
          {t("pm.workflowNextRun")}: {isoToLocalDateTime(workflow.schedule.next_run_at)}
        </p>
      )}

      <button
        type="button"
        disabled={blocked || saving}
        onClick={() => void handleSave()}
        className="w-full rounded-md border border-border-divider px-3 py-1.5 text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 disabled:cursor-not-allowed disabled:opacity-40 dark:hover:bg-[var(--color-accent)]/15"
      >
        {t("pm.workflowScheduleSave")}
      </button>
    </div>
  );
}

/**
 * 显示设置 — 看板每列的单页任务数。
 *
 * 存 `metadata.boardPageSize`：偏好按项目走，随服务端同步；写入必须走
 * [`withBoardPageSize`]（先合并旧 metadata），否则图标等兄弟字段会被
 * 后端的整体替换语义清空。下拉先改本地草稿，请求失败再回滚。
 */
function DisplaySettingsSection({ project, canGovern }: { project: PmProject; canGovern: boolean }) {
  const { t } = useTranslation();
  const updateProjectMeta = usePmProjectStore((s) => s.updateProjectMeta);
  const healthy = usePmHealthStore((s) => s.healthy);
  const blocked = healthy === false || !canGovern;
  const pageSize = parseBoardPageSize(project.metadata);

  const [draft, setDraft] = useState(pageSize);
  const [saving, setSaving] = useState(false);
  // 服务端回写（或其他客户端修改）后，草稿跟真值对齐。
  useEffect(() => {
    setDraft(pageSize);
  }, [project.id, pageSize]);

  const handleChange = useCallback(
    async (value: string) => {
      const next = Number.parseInt(value, 10);
      if (!Number.isFinite(next) || next === pageSize) {
        setDraft(pageSize);
        return;
      }
      // metadata 整体替换：合并旧字段（图标等）再回写。
      setDraft(next);
      setSaving(true);
      const ok = await updateProjectMeta(project.id, {
        metadata: withBoardPageSize(project.metadata, next),
      });
      setSaving(false);
      if (!ok) {
        setDraft(pageSize);
        showToast({ type: "error", message: t("pm.displaySettingsSaveFailed") });
      }
    },
    [pageSize, project.id, project.metadata, updateProjectMeta, t],
  );

  return (
    <div className="space-y-1.5">
      <label
        htmlFor="pm-board-page-size"
        className="block text-xs font-medium text-text-secondary"
      >
        {t("pm.settingsPanel.tasksPerPage")}
      </label>
      <Dropdown
        id="pm-board-page-size"
        value={String(draft)}
        onChange={(v) => void handleChange(v)}
        disabled={blocked || saving}
        aria-label={t("pm.settingsPanel.tasksPerPage")}
        options={BOARD_PAGE_SIZE_OPTIONS.map((n) => ({
          value: String(n),
          label: String(n),
        }))}
      />
      <p className="text-10 text-text-tertiary">
        {t("pm.settingsPanel.tasksPerPageHint")}
      </p>
    </div>
  );
}

/** 项目操作 — 删除项目（级联语义确认，从 ProjectHeader ⋮ 菜单迁入）。 */
function ProjectActionsSection({ project }: { project: PmProject }) {
  const { t } = useTranslation();
  const deleteProject = usePmProjectStore((s) => s.deleteProject);
  const healthy = usePmHealthStore((s) => s.healthy);
  const offline = healthy === false;
  const [confirmDelete, setConfirmDelete] = useState(false);

  const handleDelete = useCallback(async () => {
    setConfirmDelete(false);
    const ok = await deleteProject(project.id);
    if (ok) showToast({ type: "success", message: t("pm.projectDeleted") });
  }, [project.id, deleteProject, t]);

  return (
    <>
      <button
        type="button"
        disabled={offline}
        onClick={() => setConfirmDelete(true)}
        className="w-full rounded-md border border-danger-border/70 px-3 py-1.5 text-xs font-medium text-danger-text transition-colors hover:bg-danger-surface disabled:cursor-not-allowed disabled:opacity-40"
      >
        {t("common.deleteProject")}
      </button>

      <ConfirmDialog
        open={confirmDelete}
        title={t("pm.deleteProjectTitle")}
        message={t("pm.deleteProjectCascadeDesc", { name: project.title })}
        confirmLabel={t("common.delete")}
        destructive
        onConfirm={handleDelete}
        onCancel={() => setConfirmDelete(false)}
      />
    </>
  );
}

/** 工作流操作 — 删除工作流。 */
function WorkflowActionsSection({ workflow }: { workflow: PmWorkflow }) {
  const { t } = useTranslation();
  const deleteWorkflow = usePmWorkflowStore((s) => s.deleteWorkflow);
  const healthy = usePmHealthStore((s) => s.healthy);
  const offline = healthy === false;
  const [confirmDelete, setConfirmDelete] = useState(false);

  const handleDelete = useCallback(async () => {
    setConfirmDelete(false);
    const ok = await deleteWorkflow(workflow.id);
    if (ok) showToast({ type: "success", message: t("pm.workflowDeleted") });
  }, [workflow.id, deleteWorkflow, t]);

  return (
    <>
      <button
        type="button"
        disabled={offline}
        onClick={() => setConfirmDelete(true)}
        className="w-full rounded-md border border-danger-border/70 px-3 py-1.5 text-xs font-medium text-danger-text transition-colors hover:bg-danger-surface disabled:cursor-not-allowed disabled:opacity-40"
      >
        {t("pm.deleteWorkflow")}
      </button>

      <ConfirmDialog
        open={confirmDelete}
        title={t("pm.deleteWorkflowTitle")}
        message={t("pm.deleteWorkflowDesc", { name: workflow.title })}
        confirmLabel={t("common.delete")}
        destructive
        onConfirm={handleDelete}
        onCancel={() => setConfirmDelete(false)}
      />
    </>
  );
}

/** 服务状态 — 标题栏上的色点：颜色是健康，点击重试。 */
function ServiceStatusButton() {
  const { t } = useTranslation();
  const healthy = usePmHealthStore((s) => s.healthy);
  const checking = usePmHealthStore((s) => s.checking);
  const check = usePmHealthStore((s) => s.check);

  const state =
    healthy === true
      ? { label: t("pm.settingsPanel.serviceOnline"), dot: "bg-ok-solid" }
      : healthy === false
        ? { label: t("pm.settingsPanel.serviceOffline"), dot: "bg-danger-solid" }
        : { label: t("pm.settingsPanel.serviceUnknown"), dot: "bg-loading" };

  return (
    <button
      type="button"
      disabled={checking}
      onClick={() => void check()}
      title={state.label}
      aria-label={`${t("pm.settingsPanel.service")}: ${state.label}`}
      className="flex h-6 w-6 items-center justify-center rounded hover:bg-[var(--color-accent)]/10 disabled:opacity-40 dark:hover:bg-[var(--color-accent)]/15"
    >
      <span
        className={cn("h-2 w-2 rounded-full", state.dot, checking && "animate-pulse")}
        aria-hidden
      />
    </button>
  );
}
