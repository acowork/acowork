/**
 * WorkflowNodeEditor — workflow-template / workflow-node face of the same
 * task surface as `TaskEditDialog` (design 36 §7.2).
 *
 * Same chrome: fixed-height box, tab strip (基本信息 / 关联任务 / 文件上传 /
 * 提交记录), footer with 删除 · 取消 · 保存. Definition nodes and shared
 * templates are not persisted task rows, so 文件上传 / 提交记录 stay as
 * hints (prototype empty states) until a Run materialises a real task.
 *
 * Save stays with the caller (definition PUT / node-templates API) — this
 * dialog only owns the draft UI, matching how TaskEditDialog owns chrome
 * while `useTaskForm` owns the project-task write path.
 */

import { useEffect, useMemo, useState, type ReactNode } from "react";
import { Trash2 } from "lucide-react";
import { Dropdown } from "../../../components/common/Dropdown";
import { ConfirmDialog } from "../../../components/common/ConfirmDialog";
import { OverlayScrollbar } from "../../../components/common/OverlayScrollbar";
import { StyledInput, StyledTextarea } from "../../../components/common/StyledInput";
import { useTranslation } from "../../../i18n/useTranslation";
import { cn } from "../../../lib/utils";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_EDITOR_SIZE_CLASS,
  DIALOG_SHEET_CLASS,
} from "../../../lib/dialogChrome";
import {
  TASK_BRIEF_MAX_CHARS,
  type NodeApproval,
  type PmNodeTemplate,
  type PmWorkflowEdge,
  type PmWorkflowInstanceNode,
  type PmWorkflowMember,
  type Priority,
  type TaskType,
} from "../../../lib/pm-types";
import {
  memberOptions,
  usePmDirectoryUsers,
  useSelfAccount,
} from "../pmMembers";
import {
  TASK_EDIT_TAB_I18N,
  TASK_EDIT_TAB_ORDER,
  type TaskEditTab,
} from "../taskEditTabs";
import { useAgentStore } from "../../../stores/agentStore";
import { useUserProfileStore } from "../../../stores/userProfileStore";

const TASK_TYPES = ["task", "feature", "bug", "chore", "checkpoint", "milestone"] as const;
const PRIORITIES = ["low", "normal", "high", "urgent"] as const;
const APPROVALS: NodeApproval[] = ["auto", "human"];

const TYPE_I18N: Record<string, string> = {
  task: "pm.taskType.task",
  feature: "pm.taskType.feature",
  bug: "pm.taskType.bug",
  chore: "pm.taskType.chore",
  checkpoint: "pm.taskType.checkpoint",
  milestone: "pm.taskType.milestone",
};

const PRIORITY_I18N: Record<string, string> = {
  low: "pm.priority.low",
  normal: "pm.priority.normal",
  high: "pm.priority.high",
  urgent: "pm.priority.urgent",
};

export type WorkflowNodeDraft = {
  title: string;
  description: string;
  type: TaskType;
  priority: Priority;
  assignee: string;
  approval: NodeApproval;
};

export type WorkflowNodeEditorTarget =
  | { kind: "instance"; node: PmWorkflowInstanceNode }
  | { kind: "template"; template: PmNodeTemplate };

type Props = {
  target: WorkflowNodeEditorTarget;
  members: ReadonlyArray<PmWorkflowMember>;
  /** Canvas graph — drives the 关联任务 upstream / downstream list. */
  graph?: {
    nodes: ReadonlyArray<PmWorkflowInstanceNode>;
    edges: ReadonlyArray<PmWorkflowEdge>;
  };
  onSave: (draft: WorkflowNodeDraft) => void | Promise<void>;
  onDelete?: () => void | Promise<void>;
  onClose: () => void;
};

function draftFromTarget(target: WorkflowNodeEditorTarget): WorkflowNodeDraft {
  if (target.kind === "instance") {
    const n = target.node;
    return {
      title: n.title,
      description: n.description ?? "",
      type: n.type,
      priority: n.priority ?? "normal",
      assignee: n.assignee ?? "",
      approval: n.approval ?? "auto",
    };
  }
  const t = target.template;
  return {
    title: t.title,
    description: t.description ?? "",
    type: t.type,
    priority: t.priority,
    assignee: t.default_assignee ?? "",
    approval: t.approval,
  };
}

export function WorkflowNodeEditor({
  target,
  members,
  graph,
  onSave,
  onDelete,
  onClose,
}: Props) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<WorkflowNodeDraft>(() => draftFromTarget(target));
  const [saving, setSaving] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [tab, setTab] = useState<TaskEditTab>("basic");

  const agents = useAgentStore((s) => s.agents);
  const self = useSelfAccount();
  const localProfile = useUserProfileStore((s) => s.profile);
  const directory = usePmDirectoryUsers();

  const targetKey =
    target.kind === "instance" ? target.node.id : target.template.id;

  useEffect(() => {
    setDraft(draftFromTarget(target));
    setConfirmDelete(false);
    setTab("basic");
  }, [targetKey]); // eslint-disable-line react-hooks/exhaustive-deps -- re-seed only on identity change

  const assigneeOpts = useMemo(
    () => memberOptions(members, agents, self, localProfile, directory),
    [members, agents, self, localProfile, directory],
  );

  // Prototype / design 36 keep all four tabs; files & submissions are hint
  // panels until a Run materialises a real task row (no POST target yet).
  const tabs = TASK_EDIT_TAB_ORDER;
  const activeTab = tab;

  const neighbors = useMemo(() => {
    if (target.kind !== "instance" || !graph) {
      return { upstreams: [] as PmWorkflowInstanceNode[], downstreams: [] as PmWorkflowInstanceNode[] };
    }
    const byId = new Map(graph.nodes.map((n) => [n.id, n]));
    const id = target.node.id;
    const upstreams = graph.edges
      .filter((e) => e.to === id)
      .map((e) => byId.get(e.from))
      .filter((n): n is PmWorkflowInstanceNode => !!n);
    const downstreams = graph.edges
      .filter((e) => e.from === id)
      .map((e) => byId.get(e.to))
      .filter((n): n is PmWorkflowInstanceNode => !!n);
    return { upstreams, downstreams };
  }, [target, graph]);

  const heading =
    target.kind === "instance" ? t("pm.task.edit") : "编辑节点模板";

  const handleSave = async () => {
    const title = draft.title.trim();
    if (!title || saving) return;
    setSaving(true);
    try {
      await onSave({ ...draft, title });
      onClose();
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async () => {
    if (!onDelete || saving) return;
    setSaving(true);
    try {
      await onDelete();
      setConfirmDelete(false);
      onClose();
    } finally {
      setSaving(false);
    }
  };

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !saving) onClose();
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [onClose, saving]);

  return (
    <>
      {/* z-30 — below ConfirmDialog (z-50). Same trap as TaskEditDialog: a
          higher stack hid the delete confirm so「删除」looked dead. */}
      <div className="fixed inset-0 z-30 flex items-center justify-center">
        <div className={DIALOG_BACKDROP_CLASS} onClick={onClose} />
        <div
          className={cn(
            DIALOG_SHEET_CLASS,
            DIALOG_EDITOR_SIZE_CLASS,
            "flex w-full max-w-[640px] flex-col overflow-hidden outline-none",
          )}
          role="dialog"
          aria-modal="true"
          aria-labelledby="wf-node-editor-title"
        >
          <header className="flex shrink-0 items-center justify-between gap-2 border-b border-border-divider px-5 py-3 min-h-[var(--ui-dialog-zone-h)]">
            <h3
              id="wf-node-editor-title"
              className="min-w-0 truncate text-sm font-semibold"
            >
              {heading}
            </h3>
            <button
              type="button"
              onClick={onClose}
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-sm text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary"
              aria-label={t("common.close")}
            >
              ×
            </button>
          </header>

          <div
            role="tablist"
            className="flex shrink-0 items-center justify-center gap-1 border-b border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]"
          >
            {tabs.map((key) => (
              <button
                key={key}
                type="button"
                role="tab"
                aria-selected={activeTab === key}
                onClick={() => setTab(key)}
                className={cn(
                  "rounded-full px-3 py-1.5 text-xs font-medium transition-colors",
                  activeTab === key
                    ? "bg-surface-hover text-text"
                    : "text-text-tertiary hover:bg-[var(--color-accent)]/10",
                )}
              >
                {t(TASK_EDIT_TAB_I18N[key])}
              </button>
            ))}
          </div>

          <OverlayScrollbar fill="flex" className="px-5 py-4">
            <div className="flex min-h-full flex-col gap-3">
              {activeTab === "basic" && (
                <div className="flex min-h-0 flex-1 flex-col gap-3">
                  {target.kind === "template" && (
                    <div className="rounded-md bg-surface-subtle px-3 py-2 text-11 text-text-tertiary">
                      共享节点模板 · 拖入任意工作流画布后生成实例节点
                    </div>
                  )}

                  <Field label={t("pm.task.title")} required>
                    <StyledInput
                      value={draft.title}
                      onChange={(e) =>
                        setDraft((d) => ({ ...d, title: e.target.value }))
                      }
                      placeholder={t("pm.taskTitlePlaceholder")}
                      autoFocus
                    />
                  </Field>

                  <div className="grid grid-cols-2 gap-3">
                    <Field label={t("pm.task.type")}>
                      <Dropdown
                        value={draft.type}
                        onChange={(v) =>
                          setDraft((d) => ({ ...d, type: v as TaskType }))
                        }
                        options={TASK_TYPES.map((tt) => ({
                          value: tt,
                          label: t(TYPE_I18N[tt]),
                        }))}
                      />
                    </Field>
                    <Field label={t("pm.task.priority")}>
                      <Dropdown
                        value={draft.priority}
                        onChange={(v) =>
                          setDraft((d) => ({ ...d, priority: v as Priority }))
                        }
                        options={PRIORITIES.map((p) => ({
                          value: p,
                          label: t(PRIORITY_I18N[p]),
                        }))}
                      />
                    </Field>
                  </div>

                  <div className="grid grid-cols-2 gap-3">
                    <Field
                      label={
                        target.kind === "template"
                          ? "默认指派"
                          : t("pm.task.assignee")
                      }
                    >
                      {assigneeOpts.length > 0 ? (
                        <Dropdown
                          value={draft.assignee}
                          onChange={(v) =>
                            setDraft((d) => ({ ...d, assignee: v }))
                          }
                          options={assigneeOpts}
                          placeholder={{
                            value: "",
                            label: t("pm.task.unassigned"),
                          }}
                        />
                      ) : (
                        <p className="rounded-md border border-dashed border-border-strong px-2 py-1.5 text-11 text-text-tertiary">
                          {target.kind === "template"
                            ? "模板可不设指派；拖入工作流后再指定"
                            : t("pm.assigneeNoMembersHint")}
                        </p>
                      )}
                    </Field>
                    <Field label="节点审批（工作流）">
                      <Dropdown
                        value={draft.approval}
                        onChange={(v) =>
                          setDraft((d) => ({
                            ...d,
                            approval: v as NodeApproval,
                          }))
                        }
                        options={APPROVALS.map((a) => ({
                          value: a,
                          label: a === "auto" ? "自动审批" : "人类审批",
                        }))}
                      />
                    </Field>
                  </div>

                  <Field
                    label={t("pm.task.description")}
                    className="flex min-h-0 flex-1 flex-col"
                  >
                    <StyledTextarea
                      value={draft.description}
                      onChange={(e) =>
                        setDraft((d) => ({
                          ...d,
                          description: e.target.value,
                        }))
                      }
                      rows={5}
                      maxLength={TASK_BRIEF_MAX_CHARS}
                      placeholder={t("pm.task.descriptionPlaceholder")}
                      className="min-h-[7.5rem] flex-1 resize-none"
                    />
                    <span className="mt-1 self-end text-11 tabular-nums text-text-tertiary">
                      {draft.description.length}/{TASK_BRIEF_MAX_CHARS}
                    </span>
                  </Field>
                </div>
              )}

              {activeTab === "related" && (
                <div className="space-y-3">
                  {target.kind === "template" ? (
                    <p className="text-xs leading-relaxed text-text-tertiary">
                      模板无上下游。放入某工作流画布并连线后，实例节点的关联关系以画布为准。
                    </p>
                  ) : (
                    <>
                      <p className="text-xs leading-relaxed text-text-tertiary">
                        工作流节点的先后关系以画布连线为准，此处只读。改边请回画布拖桩点。
                      </p>
                      <NeighborList
                        label="上游"
                        nodes={neighbors.upstreams}
                        empty="无上游节点"
                      />
                      <NeighborList
                        label="下游"
                        nodes={neighbors.downstreams}
                        empty="无下游节点"
                      />
                    </>
                  )}
                </div>
              )}

              {activeTab === "files" && (
                <p className="py-8 text-center text-xs leading-relaxed text-text-tertiary">
                  附件与项目任务相同：开跑物化成任务后可在此上传。
                  <br />
                  定义节点本身不存附件。
                </p>
              )}

              {activeTab === "submissions" && (
                <p className="py-8 text-center text-xs leading-relaxed text-text-tertiary">
                  尚无提交记录。开跑后 Bot 提交会出现在这里（与项目任务同一套活动流）。
                </p>
              )}
            </div>
          </OverlayScrollbar>

          <footer className="flex shrink-0 items-center gap-2 border-t border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]">
            {onDelete && (
              <button
                type="button"
                onClick={() => setConfirmDelete(true)}
                disabled={saving}
                className="inline-flex items-center justify-center gap-1 rounded-md bg-danger-solid px-3 py-1.5 text-xs font-medium text-white hover:bg-danger-solid disabled:opacity-50"
              >
                <Trash2 className="h-3 w-3" aria-hidden />
                {t("pm.task.delete")}
              </button>
            )}
            <div className="flex-1" />
            <button
              type="button"
              disabled={saving}
              onClick={onClose}
              className="rounded-md px-3 py-1.5 text-xs text-text-secondary hover:bg-[var(--color-accent)]/10"
            >
              {t("common.cancel")}
            </button>
            <button
              type="button"
              disabled={saving || !draft.title.trim()}
              onClick={() => void handleSave()}
              className="rounded-md btn-accent px-4 py-1.5 text-xs font-medium disabled:opacity-50"
            >
              {saving ? t("common.saving") : t("pm.task.save")}
            </button>
          </footer>
        </div>
      </div>

      <ConfirmDialog
        open={confirmDelete}
        title={target.kind === "template" ? "删除节点模板" : "删除节点"}
        message={
          target.kind === "template"
            ? `确定删除模板「${draft.title}」？已放入画布的实例节点会保留已拷贝字段。`
            : `确定删除节点「${draft.title}」？相关连线也会移除。`
        }
        confirmLabel={t("common.delete")}
        destructive
        onConfirm={() => void handleDelete()}
        onCancel={() => setConfirmDelete(false)}
      />
    </>
  );
}

function NeighborList({
  label,
  nodes,
  empty,
}: {
  label: string;
  nodes: ReadonlyArray<PmWorkflowInstanceNode>;
  empty: string;
}) {
  return (
    <div>
      <div className="mb-1.5 text-11 font-medium uppercase tracking-wide text-text-tertiary">
        {label}
      </div>
      {nodes.length === 0 ? (
        <p className="text-xs italic text-text-tertiary">{empty}</p>
      ) : (
        <ul className="space-y-1">
          {nodes.map((n) => (
            <li
              key={n.id}
              className="rounded-md border border-border-outer bg-panel-block px-2.5 py-1.5 text-xs text-text"
            >
              {n.title}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function Field({
  label,
  required,
  children,
  className,
}: {
  label: string;
  required?: boolean;
  children: ReactNode;
  className?: string;
}) {
  return (
    <label className={cn("block", className)}>
      <span className="mb-1 block text-11 font-medium text-text-tertiary">
        {label}
        {required && <span className="ml-0.5 text-danger-icon">*</span>}
      </span>
      {children}
    </label>
  );
}
