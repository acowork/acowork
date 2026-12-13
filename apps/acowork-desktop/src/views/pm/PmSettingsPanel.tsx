/**
 * PmSettingsPanel — pm 视图右侧设置面板。
 *
 * Shell: RightSettingsShell（与 Docs 同构）。内容分区用 Settings dialog
 * 的 SettingsSection / SettingsBlock / SettingsRow，不再用 ExpandableRow
 * 手风琴卡。
 *
 * `usePmWorkflowStore.activePane` 决定面板面向：
 * - `projects`：项目信息 / 显示设置 / 成员 / 删除
 * - `workflows`：工作流信息（含图标）/ 周期与状态 / 成员 / 删除
 *
 * 服务状态是一个全局动作，放在标题栏右上角的色点上（颜色是健康，点击重试）。
 * 离线（healthy === false）时禁用全部写操作，与视图其余部分一致。
 */

import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import {
  DIALOG_GHOST_BTN_CLASS,
  DIALOG_PRIMARY_BTN_CLASS,
} from "../../lib/dialogChrome";
import { Dropdown } from "../../components/common/Dropdown";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";
import { ProjectIconPicker } from "../../components/common/ProjectIconPicker";
import { StyledInput } from "../../components/common/StyledInput";
import { RightSettingsShell } from "../../components/layout/RightSettingsShell";
import {
  SettingsBlock,
  SettingsRow,
  SettingsSection,
} from "../../components/settings/SettingsSection";
import { CONTROL_SURFACE_CLASS, interactiveHover } from "../../lib/ui-styles";

/** Right-rail row control — fills the SettingsRow controlGrow column. */
const ROW_CONTROL =
  `${CONTROL_SURFACE_CLASS} w-full rounded-full py-1.5 text-[length:var(--ui-text-chrome)]`;
const ROW_DROPDOWN = "w-full";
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

/** UI period including 「无」 — maps to `schedule: null` on save. */
type WorkflowPeriodChoice = "none" | WorkflowPeriod;
const WORKFLOW_PERIODS: WorkflowPeriodChoice[] = [
  "none",
  "once",
  "hourly",
  "daily",
  "weekly",
];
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
    <RightSettingsShell
      width={width}
      title={
        isWorkflow ? t("pm.settingsPanel.workflowTitle") : t("pm.settingsPanel.title")
      }
      trailing={<ServiceStatusButton />}
      onClose={onClose}
      onResizeStart={onResizeStart}
      overlay={overlay}
      empty={
        !container ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center">
            <p className="text-[length:var(--ui-text-size)] text-text-tertiary">
              {isWorkflow ? t("pm.settingsPanel.noWorkflow") : t("pm.settingsPanel.noProject")}
            </p>
          </div>
        ) : undefined
      }
    >
      {isWorkflow && workflow ? (
        <>
          <SettingsSection title={t("pm.settingsPanel.workflowInfo")}>
            <WorkflowInfoSection workflow={workflow} canGovern={canGovern} />
          </SettingsSection>
          <SettingsSection title={t("pm.settingsPanel.workflowSchedule")}>
            <WorkflowScheduleSection workflow={workflow} canGovern={canGovern} />
          </SettingsSection>
          <SettingsSection title={t("pm.settingsPanel.members")}>
            <SettingsBlock>
              <MemberManagerSection kind="workflow" container={workflow} />
            </SettingsBlock>
          </SettingsSection>
          {canGovern && (
            <SettingsSection title={t("pm.settingsPanel.workflowActions")}>
              <SettingsBlock>
                <WorkflowActionsSection workflow={workflow} />
              </SettingsBlock>
            </SettingsSection>
          )}
        </>
      ) : project ? (
        <>
          <SettingsSection title={t("pm.settingsPanel.info")}>
            <ProjectInfoSection project={project} canGovern={canGovern} />
          </SettingsSection>
          <SettingsSection title={t("pm.settingsPanel.display")}>
            <DisplaySettingsSection project={project} canGovern={canGovern} />
          </SettingsSection>
          <SettingsSection title={t("pm.settingsPanel.members")}>
            <SettingsBlock>
              <MemberManagerSection kind="project" container={project} />
            </SettingsBlock>
          </SettingsSection>
          {canGovern && (
            <SettingsSection title={t("pm.settingsPanel.actions")}>
              <SettingsBlock>
                <ProjectActionsSection project={project} />
              </SettingsBlock>
            </SettingsSection>
          )}
        </>
      ) : null}
    </RightSettingsShell>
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
    <>
      <SettingsBlock>
        <div className="flex items-center gap-4">
          <ProjectIconPicker
            mode="project"
            project={project}
            value={currentIcon}
            disabled={blocked}
            onChange={(ref) => void saveIcon(ref)}
          />
          <div className="min-w-0">
            <p className="truncate text-[length:var(--ui-font-size)] font-medium text-text-primary">
              {project.title}
            </p>
            <p
              className="mt-0.5 truncate text-[length:var(--ui-text-chrome)] text-text-tertiary"
              title={project.id}
            >
              ID: {project.id}
            </p>
          </div>
        </div>
      </SettingsBlock>
      <SettingsRow
        controlGrow
        title={t("pm.projectName")}
        control={
          <StyledInput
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
            className={cn(ROW_CONTROL, "disabled:cursor-not-allowed disabled:opacity-50")}
            aria-label={t("pm.projectName")}
          />
        }
      />
      <SettingsRow
        controlGrow
        title={t("pm.projectRemark")}
        control={
          <StyledInput
            value={descDraft}
            disabled={blocked}
            onChange={(e) => setDescDraft(e.target.value)}
            onBlur={saveDesc}
            className={cn(
              ROW_CONTROL,
              "text-text-tertiary disabled:cursor-not-allowed disabled:opacity-50",
            )}
            placeholder={t("pm.noDescription")}
            aria-label={t("pm.projectRemark")}
          />
        }
      />
    </>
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
    <>
      <SettingsBlock>
        <div className="flex items-center gap-4">
          <ProjectIconPicker
            mode="workflow"
            workflow={workflow}
            value={currentIcon}
            disabled={blocked}
            onChange={(ref) => void saveIcon(ref)}
          />
          <div className="min-w-0">
            <p className="truncate text-[length:var(--ui-font-size)] font-medium text-text-primary">
              {workflow.title}
            </p>
            <p
              className="mt-0.5 truncate text-[length:var(--ui-text-chrome)] text-text-tertiary"
              title={workflow.id}
            >
              ID: {workflow.id}
            </p>
          </div>
        </div>
      </SettingsBlock>
      <SettingsRow
        controlGrow
        title={t("pm.projectName")}
        control={
          <StyledInput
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
            className={cn(ROW_CONTROL, "disabled:cursor-not-allowed disabled:opacity-50")}
            aria-label={t("pm.projectName")}
          />
        }
      />
      <SettingsRow
        controlGrow
        title={t("pm.projectRemark")}
        control={
          <StyledInput
            value={descDraft}
            disabled={blocked}
            onChange={(e) => setDescDraft(e.target.value)}
            onBlur={saveDesc}
            className={cn(
              ROW_CONTROL,
              "text-text-tertiary disabled:cursor-not-allowed disabled:opacity-50",
            )}
            placeholder={t("pm.noDescription")}
            aria-label={t("pm.projectRemark")}
          />
        }
      />
    </>
  );
}

/**
 * 工作流周期 + 状态。保存走 `updateWorkflowMeta`。
 *
 * 「无」= `schedule: null`（不进周期扫描，仅手动开跑）；「一次」仍是预约
 * 到点跑一轮。选「无」时不要求开始时间。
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

  const [period, setPeriod] = useState<WorkflowPeriodChoice>(
    workflow.schedule?.period ?? "none",
  );
  const [startAt, setStartAt] = useState(
    () => isoToLocalDateTime(workflow.schedule?.start_at) || nowDateTimeField(),
  );
  const [status, setStatus] = useState<WorkflowStatus>(workflow.status);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setPeriod(workflow.schedule?.period ?? "none");
    setStartAt(isoToLocalDateTime(workflow.schedule?.start_at) || nowDateTimeField());
    setStatus(workflow.status);
  }, [workflow.id, workflow.schedule?.period, workflow.schedule?.start_at, workflow.status]);

  const handleSave = useCallback(async () => {
    let patch: { status: WorkflowStatus; schedule: PmWorkflowSchedule | null };
    if (period === "none") {
      patch = { status, schedule: null };
    } else {
      const startIso = startAt ? localDateTimeToIso(startAt) : "";
      if (!startIso) {
        showToast({ type: "error", message: t("pm.workflowScheduleStartRequired") });
        return;
      }
      patch = {
        status,
        schedule: {
          period,
          start_at: startIso,
          next_run_at: workflow.schedule?.next_run_at ?? null,
        },
      };
    }
    setSaving(true);
    const ok = await updateWorkflowMeta(workflow.id, patch);
    setSaving(false);
    if (ok) showToast({ type: "success", message: t("pm.workflowUpdated") });
  }, [period, startAt, status, workflow, updateWorkflowMeta, t]);

  return (
    <>
      <SettingsRow
        controlGrow
        title={t("pm.workflowStatusLabel")}
        control={
          <Dropdown
            id="pm-workflow-status"
            value={status}
            onChange={(v) => setStatus(v as WorkflowStatus)}
            disabled={blocked || saving}
            aria-label={t("pm.workflowStatusLabel")}
            className={ROW_DROPDOWN}
            options={WORKFLOW_STATUSES.map((s) => ({
              value: s,
              label: t(`pm.workflowStatus_${s}`),
            }))}
          />
        }
      />
      <SettingsRow
        controlGrow
        title={t("pm.workflowPeriodLabel")}
        control={
          <Dropdown
            id="pm-workflow-period"
            value={period}
            onChange={(v) => setPeriod(v as WorkflowPeriodChoice)}
            disabled={blocked || saving}
            aria-label={t("pm.workflowPeriodLabel")}
            className={ROW_DROPDOWN}
            options={WORKFLOW_PERIODS.map((p) => ({
              value: p,
              label: t(`pm.workflowPeriod_${p}`),
            }))}
          />
        }
      />
      {period !== "none" && (
        <SettingsRow
          controlGrow
          title={t("pm.workflowStartAt")}
          control={
            <StyledInput
              id="pm-workflow-start-at"
              type="datetime-local"
              value={startAt}
              disabled={blocked || saving}
              onChange={(e) => setStartAt(e.target.value)}
              className={cn(ROW_CONTROL, "disabled:cursor-not-allowed disabled:opacity-50")}
              aria-label={t("pm.workflowStartAt")}
            />
          }
        />
      )}
      {period !== "none" && workflow.schedule?.next_run_at && (
        <SettingsRow
          controlGrow
          title={t("pm.workflowNextRun")}
          control={
            <span className="block w-full truncate text-right text-[length:var(--ui-text-chrome)] text-text-tertiary">
              {isoToLocalDateTime(workflow.schedule.next_run_at)}
            </span>
          }
        />
      )}
      <SettingsBlock>
        <button
          type="button"
          disabled={blocked || saving}
          onClick={() => void handleSave()}
          className={cn(DIALOG_PRIMARY_BTN_CLASS, "w-full disabled:cursor-not-allowed")}
        >
          {t("pm.workflowScheduleSave")}
        </button>
      </SettingsBlock>
    </>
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
    <SettingsRow
      controlGrow
      title={t("pm.settingsPanel.tasksPerPage")}
      description={t("pm.settingsPanel.tasksPerPageHint")}
      control={
        <Dropdown
          id="pm-board-page-size"
          value={String(draft)}
          onChange={(v) => void handleChange(v)}
          disabled={blocked || saving}
          aria-label={t("pm.settingsPanel.tasksPerPage")}
          className={ROW_DROPDOWN}
          options={BOARD_PAGE_SIZE_OPTIONS.map((n) => ({
            value: String(n),
            label: String(n),
          }))}
        />
      }
    />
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
        className={cn(
          DIALOG_GHOST_BTN_CLASS,
          "w-full border border-danger-border/70 text-danger-text hover:bg-danger-surface disabled:cursor-not-allowed disabled:opacity-40",
        )}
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
        className={cn(
          DIALOG_GHOST_BTN_CLASS,
          "w-full border border-danger-border/70 text-danger-text hover:bg-danger-surface disabled:cursor-not-allowed disabled:opacity-40",
        )}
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
      className={cn(
        "flex h-8 w-8 items-center justify-center rounded-lg disabled:opacity-40",
        interactiveHover,
      )}
    >
      <span
        className={cn("h-2 w-2 rounded-full", state.dot, checking && "animate-pulse")}
        aria-hidden
      />
    </button>
  );
}
