/**
 * useTaskForm — the task form's state, options and save path.
 *
 * Extracted from `TaskEditDialog` when the create/edit form and the task
 * detail were folded into one dialog (`TaskEditDialog`). The dialog owns chrome,
 * tabs and mode; this owns nothing but the form, so the same field set can
 * render read-only (view) or editable (edit/create) without a second copy of
 * the business rules living in the component.
 *
 * Save contract (verified against the server, not against the old client):
 * `CreateTask` on `POST /projects/:pid/tasks` accepts `assignee`, `due_at` and
 * `start_at` — see `CreateTask` in `core/acowork-pm/src/types.rs`. The previous
 * caller believed it did not and issued a follow-up `updateTask` for those three
 * fields, which cost a round-trip and, when that second call failed, left a
 * created-but-unassigned row behind (the catch only toasted). One call now.
 *
 * Parent task is the one field with its own endpoint (`reparentTask`) — the
 * server deliberately refuses `parent_id` on update (`types.rs`: "只能通过显式
 * 端点设置"), so an edit that moved the task still issues the second call.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createTask, reparentTask, updateTask } from "../../lib/pm-api";
import { nowDateTimeField } from "../../components/common/calendarGrid";
import { useAgentStore } from "../../stores/agentStore";
import { usePmBoardStore } from "../../stores/pm/boardStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { useUserProfileStore } from "../../stores/userProfileStore";
import {
  memberOptions,
  reviewerOptions as reviewerOptionsOf,
  usePmDirectoryUsers,
  useSelfAccount,
} from "./pmMembers";
import type { PmDependencyGate, PmTaskResponse, Priority, TaskType } from "../../lib/pm-types";
import { forcedApprovedGate } from "../../lib/taskTree";

// ── Date fields ───────────────────────────────────────────────────────

/**
 * A local wall-clock field (`YYYY-MM-DDTHH:mm`) → the stored UTC instant.
 *
 * The field carries no timezone suffix, so it is parsed as local time (per
 * spec a date-time form without an offset is local). `new Date("2026-10-30")`
 * would parse as UTC midnight and shift the rendered day west of UTC. Paired
 * with `isoToLocalDateTime` so an edit round-trip never drifts.
 *
 * ponytail: a wall-clock time DST skips (02:30 on a spring-forward day) is
 * shifted an hour by the engine — once a year, silently.
 */
export function localDateTimeToIso(field: string): string {
  const withTime = field.includes("T") ? field : `${field}T00:00`;
  return new Date(`${withTime}:00`).toISOString();
}

/** The local wall clock of a stored instant — what the picker edits. */
export function isoToLocalDateTime(iso?: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 16);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

// ── Public shape ──────────────────────────────────────────────────────

export interface TaskFormValues {
  title: string;
  type: TaskType;
  priority: Priority;
  description: string;
  /** `""` = unassigned. Value is an `instance_id` / `user_id` (ADR-073). */
  assignee: string;
  /**
   * 审批人（`user_id`）。`""` = **跟随容器 owner** —— 这不是"没设置"，而是
   * 默认设置本身：服务端的 `reviewer_id: null` 就是它，转让后自动跟着走。
   */
  reviewerId: string;
  /** Local wall clock (`YYYY-MM-DDTHH:mm`) or `""`. */
  dueAt: string;
  startAt: string;
  /** `""` = top level. */
  parentId: string;
  /**
   * 依赖边：id + 解锁条件（ADR-125）。**一个数组装两件事**是刻意的 ——
   * 并行数组（ids + 另一份闸门表）会各自走样，而这正是"保存时把某个依赖
   * 字段悄悄抹平"那类 bug 的温床。
   */
  dependsOn: TaskFormDependency[];
}

/** 表单里的一条依赖边。`gate` 缺省 = `submitted`（提交即解锁）。 */
export interface TaskFormDependency {
  id: string;
  gate: PmDependencyGate;
}

export type TaskSaveOutcome =
  | { ok: true; taskId: string }
  | { ok: false; reason: "title_required" }
  | { ok: false; reason: "failed"; message: string };

export interface UseTaskFormArgs {
  /** Target project. In edit mode this is the task's own project. */
  projectId: string;
  /** Present in edit mode; `null`/`undefined` means create. */
  initial?: PmTaskResponse | null;
  /** Create mode only: pre-selected parent (the "add subtask" entry). */
  defaultParentId?: string | null;
  /**
   * 上游任务类型查询（ADR-125 D7）。指向上游 `checkpoint` / `bug` 的边只能
   * "等验收"，服务端会拒收 `submitted`。表单在**建边**和**保存**两处都要用
   * 同一条规则，所以这里注入一个查询函数而不是把整个 `tasks` 数组塞进来：
   * 表单只需要"这条边的上游是什么类型"这一个事实。
   */
  upstreamTypeFor?: (id: string) => TaskType | undefined;
}

export interface TaskForm {
  values: TaskFormValues;
  setTitle: (v: string) => void;
  setType: (v: TaskType) => void;
  setPriority: (v: Priority) => void;
  setDescription: (v: string) => void;
  setAssignee: (v: string) => void;
  setReviewer: (v: string) => void;
  setDueAt: (v: string) => void;
  setStartAt: (v: string) => void;
  setParentId: (v: string) => void;
  toggleDependency: (id: string) => void;
  /**
   * Switch one edge's unlock condition (ADR-125): `submitted` = the upstream's
   * submission releases this task (default), `approved` = wait for the human.
   * A separate setter, not a flag on `toggleDependency`: adding an edge and
   * changing what it waits for are two different intentions.
   */
  setDependencyGate: (id: string, gate: PmDependencyGate) => void;
  /** Assignee candidates = project members (server enforces the membership). */
  assigneeOptions: Array<{ value: string; label: string }>;
  /**
   * 审批人候选 = 项目的**人类**成员。空数组时界面说明原因（与负责人同一套
   * 提示语），而不是给一个必然被服务端拒绝的下拉框。
   */
  reviewerOptions: Array<{ value: string; label: string }>;
  /** False when the project has no members at all — the assignee row says why. */
  hasMembers: boolean;
  saving: boolean;
  /** Any field differs from what the row was opened with. */
  dirty: boolean;
  /** Throw away the draft and show the row's persisted values again. */
  reset: () => void;
  save: () => Promise<TaskSaveOutcome>;
}

// ── Hook ──────────────────────────────────────────────────────────────

export function useTaskForm({
  projectId,
  initial = null,
  defaultParentId = null,
  upstreamTypeFor,
}: UseTaskFormArgs): TaskForm {
  const isEdit = !!initial;

  const agents = useAgentStore((s) => s.agents);
  const fetchAgents = useAgentStore((s) => s.fetchAgents);
  const reloadBoard = usePmBoardStore((s) => s.reload);
  // Selector returns the array element (find), never a fresh object — the
  // zustand v5 snapshot contract.
  const project = usePmProjectStore((s) => s.projects.find((p) => p.id === projectId));
  const selfAccount = useSelfAccount();
  const localProfile = useUserProfileStore((s) => s.profile);
  const directory = usePmDirectoryUsers();

  const snapshot = useMemo<TaskFormValues>(
    () => ({
      title: initial?.title ?? "",
      type: initial?.type ?? "task",
      priority: initial?.priority ?? "normal",
      description: initial?.description ?? "",
      assignee: initial?.assignee ?? "",
      // 空串 = 跟随 owner。读回的是**存储值**（`reviewer_id`），不是派生值
      // `reviewer` —— 否则一次"跟随 owner"的保存会被固化成显式指派。
      reviewerId: initial?.reviewer_id ?? "",
      dueAt: isoToLocalDateTime(initial?.due_at),
      // 创建时默认"现在"：当前的本地分钟 ≤ now → 到期即派发。服务端的缺省
      // 也是 `now`（没给就填当前时刻），这里预填只是让**显示的**与**存的**
      // 一致——不再是一片空白，让人以为"没排期 = 不会派发"。
      startAt: initial ? isoToLocalDateTime(initial.start_at) : nowDateTimeField(),
      parentId: initial?.parent_id ?? defaultParentId ?? "",
      // 只留 id + 闸门：`kind` 不是这一层的维度（依赖 = 阻塞），保存时统一写
      // `blocks`。曾经的写法连 `kind` 一起丢、保存时补 `relates`，把服务端数据
      // 改坏了；同一个坑对 `unblocks_on` 也成立，所以它必须原样读回来 —— 缺字段
      // 读作 `submitted`，与服务端 serde 缺省一致。
      dependsOn:
        initial?.depends_on?.map((d) => ({
          id: d.task_id,
          gate: d.unblocks_on ?? "submitted",
        })) ?? [],
    }),
    [initial, defaultParentId],
  );

  const [values, setValues] = useState<TaskFormValues>(snapshot);
  const [saving, setSaving] = useState(false);

  // Re-key the form when the dialog switches rows (subtask-tree navigation,
  // create -> view after save). Without this the fields keep the previous
  // task's content — the exact class of bug a keyed surface avoids.
  //
  // Keyed on the row's IDENTITY, not on the object: a caller that re-parses or
  // re-maps its row on every render would otherwise reset the form mid-keystroke
  // and spin forever (adjust-state-during-render is React's sanctioned form of
  // this, and it costs no extra pass).
  const rowKey = `${initial?.id ?? "new"}|${defaultParentId ?? ""}`;
  const [keyedRow, setKeyedRow] = useState(rowKey);
  if (keyedRow !== rowKey) {
    setKeyedRow(rowKey);
    setValues(snapshot);
  }

  const patch = useCallback(
    (p: Partial<TaskFormValues>) => setValues((prev) => ({ ...prev, ...p })),
    [],
  );

  // Leaving an unsaved form has to put the row back, not keep the abandoned
  // draft: the form stays mounted across view <-> edit, so a "discard" that
  // only changed the mode would resurrect the typed-but-rejected values the
  // next time the user pressed 编辑.
  const reset = useCallback(() => setValues(snapshot), [snapshot]);

  // Assignee dropdown needs the agent registry.
  useEffect(() => {
    if (Object.keys(agents).length === 0) void fetchAgents();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ADR-073: option value is `instance_id`, matching `task.assignee`.
  // ADR-076 §决策 11: candidates come from `project.members` (agents AND the
  // human creator), not from agentStore — otherwise the human member is
  // unassignable. The server validates assignee ∈ members.
  const assigneeOptions = useMemo(
    () => memberOptions(project?.members ?? [], agents, selfAccount, localProfile, directory),
    [project?.members, agents, selfAccount, localProfile, directory],
  );

  // 审批人只列人类成员：验收是一道人工闸（ADR-125 D6），agent 出现在这里
  // 只是个必然 400 的选项。判据在服务端 store，这里是给人省一次报错。
  const reviewerOptions = useMemo(
    () => reviewerOptionsOf(project?.members ?? [], agents, selfAccount, localProfile, directory),
    [project?.members, agents, selfAccount, localProfile, directory],
  );

  // 父任务 / 依赖的候选集不再在表单层摊平：候选是一棵树里的一块，排除规则
  // （自己的子树、传递依赖自己的那些）在 `lib/taskTree`，由选择器直接读
  // `boardStore.tasks` 自己算。表单只持有值（`parentId` / `dependsOn`），
  // 不再持有"选项列表"这种派生物。

  // Field-by-field compare would need a comparator per type; the values object
  // is flat scalars + one id array, so a structural compare is exact and cheap.
  const dirty = useMemo(
    () => JSON.stringify(values) !== JSON.stringify(snapshot),
    [values, snapshot],
  );

  // A second click while the first save is still in flight must not reach the
  // server: `saving` disables the button, but that state only lands on the
  // NEXT render, so two clicks inside one frame would both pass the guard and
  // create two rows. The in-flight promise is the real guard — a second
  // `save()` joins the run that is already on the wire instead of issuing
  // another request.
  const inflight = useRef<Promise<TaskSaveOutcome> | null>(null);

  const runSave = useCallback(async (): Promise<TaskSaveOutcome> => {
    const title = values.title.trim();
    if (!title) return { ok: false, reason: "title_required" };
    setSaving(true);
    try {
      // 依赖只有一种语义：阻塞。所以这里没有 kind 选择器 —— 早先这一行写的是
      // `kind: "relates"`（硬编码），后果是：凡是从这个 dialog 保存过一次的
      // 任务，它的**全部** `blocks` 依赖当场被降级成不参与任何闸门的 `relates`，
      // 依赖再也拦不住派发。表单里没有 kind 这一维，就没有第二种可能。
      //
      // 全量提交（不是只提交增删的边）是刻意的：语义单一之后全量写是幂等的，
      // 顺带把历史遗留的 `relates` 边修回 `blocks`（服务端也有一条一次性迁移
      // 做同一件事，两条路径指向同一个终态）。
      const dependsOn = values.dependsOn.map((d) => ({
        task_id: d.id,
        kind: "blocks" as const,
        // D7 兜底：表单里两条路径都已经不让强制边放宽，这里再按同一规则算一遍，
        // 因为 `dependsOn` 也可以来自 `initial`（历史数据 / 上游类型后来才可见）。
        // 一条 400 的依赖边没有任何用户能理解的解释，不如提交前就对齐。
        unblocks_on: forcedApprovedGate(upstreamTypeFor?.(d.id))
          ? ("approved" as const)
          : d.gate,
      }));
      const dueIso = values.dueAt ? localDateTimeToIso(values.dueAt) : null;
      const startIso = values.startAt ? localDateTimeToIso(values.startAt) : null;

      if (isEdit && initial) {
        await updateTask(initial.id, {
          title,
          description: values.description.trim() || undefined,
          type: values.type,
          priority: values.priority,
          assignee: values.assignee || null,
          // `null` = 恢复默认（跟随 owner）；服务端三态字段把它读作"清空覆盖"。
          reviewer_id: values.reviewerId || null,
          due_at: dueIso,
          start_at: startIso,
          depends_on: dependsOn,
        });
        if (values.parentId !== (initial.parent_id ?? "")) {
          await reparentTask(initial.id, values.parentId || null);
        }
        await reloadBoard();
        return { ok: true, taskId: initial.id };
      }

      const created = await createTask(projectId, {
        title,
        description: values.description.trim() || undefined,
        type: values.type,
        priority: values.priority,
        assignee: values.assignee || null,
        reviewer_id: values.reviewerId || null,
        due_at: dueIso,
        start_at: startIso,
        parent_task_id: values.parentId || null,
        depends_on: dependsOn,
      });
      await reloadBoard();
      return { ok: true, taskId: created.id };
    } catch (e) {
      return {
        ok: false,
        reason: "failed",
        message: e instanceof Error ? e.message : String(e),
      };
    } finally {
      setSaving(false);
    }
  }, [values, isEdit, initial, projectId, reloadBoard]);

  const save = useCallback((): Promise<TaskSaveOutcome> => {
    if (inflight.current) return inflight.current;
    const run = runSave();
    inflight.current = run;
    // Release the slot once the run settles, so the next save starts clean.
    void run.then(
      () => {
        inflight.current = null;
      },
      () => {
        inflight.current = null;
      },
    );
    return run;
  }, [runSave]);

  return {
    values,
    setTitle: (v) => patch({ title: v }),
    setType: (v) => patch({ type: v }),
    setPriority: (v) => patch({ priority: v }),
    setDescription: (v) => patch({ description: v }),
    setAssignee: (v) => patch({ assignee: v }),
    setReviewer: (v) => patch({ reviewerId: v }),
    setDueAt: (v) => patch({ dueAt: v }),
    setStartAt: (v) => patch({ startAt: v }),
    setParentId: (v) => patch({ parentId: v }),
    toggleDependency: (id) =>
      setValues((prev) => ({
        ...prev,
        dependsOn: prev.dependsOn.some((d) => d.id === id)
          ? prev.dependsOn.filter((d) => d.id !== id)
          // 新边默认 `submitted`：ADR-125 的默认值是"提交即解锁"，收紧必须是
          // 一次显式点击，而不是加一条依赖就自动等验收。D7 的结论类上游是唯一
          // 例外 —— 那条边在服务端不可能成立为 `submitted`，边一建就得是收紧态。
          : [
              ...prev.dependsOn,
              {
                id,
                gate: forcedApprovedGate(upstreamTypeFor?.(id))
                  ? ("approved" as const)
                  : ("submitted" as const),
              },
            ],
      })),
    setDependencyGate: (id, gate) =>
      setValues((prev) => ({
        ...prev,
        dependsOn: prev.dependsOn.map((d) =>
          d.id === id
            ? {
                ...d,
                // 强制边收下收紧、拒收放宽：服务端 400 之前先在表单里把方向
                // 挡掉，用户拿到的是"按不动"，不是保存后的报错。
                gate:
                  gate === "submitted" && forcedApprovedGate(upstreamTypeFor?.(id))
                    ? ("approved" as const)
                    : gate,
              }
            : d,
        ),
      })),
    assigneeOptions,
    reviewerOptions,
    hasMembers: (project?.members.length ?? 0) > 0,
    saving,
    dirty,
    reset,
    save,
  };
}
