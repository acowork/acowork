/**
 * TaskEditDialog — the one task surface.
 *
 * This is the box that has always served 新建任务 and 编辑任务, extended with
 * the three capabilities that used to live in the retired TaskDetailDialog:
 * 附件上传, 子任务, 删除. The detail dialog is gone rather than the form,
 * because a read-only copy of the same nine fields is a second place for the
 * two faces to drift apart (it printed a bare parent uuid where the form
 * showed a picker), and because it turned a simple box into a five-tab shell
 * whose height changed with every tab.
 *
 * Gating is a server fact, not a layout preference: attachments upload to
 * `POST /tasks/{tid}/attachments` (core/acowork-pm/src/api/routes.rs:106) and
 * children need a parent id, so 子任务 / 删除 only exist once the row is
 * persisted. 文件上传 exists in both modes, but pays the same price differently:
 * a new task has no id yet, so the picked files wait in a local queue and are
 * posted in order the moment the create call returns the row (see `handleSave`).
 *
 * The body is TABS (基本信息 / 关联任务 / 文件上传 / 提交记录), on the same
 * shell as GlobalSearchDialog: a fixed-height strip under the title and one
 * body region that scrolls. Stacking four unrelated kinds of content in one
 * column produced a very long scroll in which the thing the reader came for —
 * what the agent actually handed in — sat below a file grid. Tabs are a
 * partition of that column, not a second copy of the fields.
 *
 * Saving is "submit, then close": the request goes out first, the box closes
 * only after the server confirms the row, and a failed save keeps the box open
 * with the draft intact (see `handleSave`). That is true for every shape of
 * the form — 新建任务 / 编辑任务 / 新建子任务 — so the box never survives a
 * successful save and the user never has to click twice to be done.
 *
 * Height is FIXED (`h-[600px]`, capped by `max-h-[90vh]`) with the body
 * scrolling. Sections appearing after the first save, jumping to a child row,
 * or switching tabs must not resize the dialog — that resize was the "跳来跳去"
 * the retired detail shell produced. Inside that fixed height the zones follow
 * one rule: the header is the dialog's identity (title + close), the body is
 * the row's fields (状态 included — it is one more "what is this task now"),
 * and the footer is the FORM's commit path with 删除 parked at the far left,
 * away from 保存. 描述 absorbs whatever height the column has left over instead
 * of the form ending in a dead strip above the footer.
 *
 * Leaving a dirty form is guarded exactly once (`requestLeave`); the confirm's
 * own button exits directly (`leave`). Calling back into the guard from the
 * confirm re-armed the same dialog, which is why 放弃修改 used to do nothing.
 *
 * Status transitions live in the board (drag between columns) and on the task
 * card's 批准/拒绝 buttons, both of which call the same `boardStore.moveTask`.
 * The 基本信息 tab carries a third door to the same write (`TaskStatusMove`):
 * not every view lets the user drag a card, and dragging is a precise act that
 * not every user can perform. It writes the server immediately — it does not
 * pass through 保存 — which is why it is not wired into `useTaskForm`.
 *
 * 批准 / 拒绝 (审核) also write the server row directly, and they live in the
 * 基本信息 tab's audit strip — the one place that already prints who created the
 * task and when, i.e. the facts the decision rests on. Every row that
 * `needsHumanReview` reports carries them; 拒绝 goes through `RejectDialog` so
 * the reason reaches the server as `_comment`, exactly as on a task card.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Trash2, Play } from "lucide-react";
import { usePmTaskDetailStore, type TaskFrame } from "../../stores/pm/taskDetailStore";
import { usePmBoardStore } from "../../stores/pm/boardStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_EDITOR_SIZE_CLASS,
  DIALOG_SHEET_CLASS,
} from "../../lib/dialogChrome";
import { SubtaskTree } from "./SubtaskTree";
import { TaskStatusMove } from "./TaskStatusMove";
import { DependencyPicker, ParentTaskPicker } from "./TaskTreePicker";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { StyledInput, StyledTextarea } from "../../components/common/StyledInput";
import { DateTimePicker } from "../../components/common/DateTimePicker";
import { Dropdown } from "../../components/common/Dropdown";
import { showToast } from "../../components/common/ToastProvider";
import { attachmentUrl, deleteTask, retryTaskDispatch, uploadAttachment as pmApiUploadAttachment } from "../../lib/pm-api";
import { canViewExecSession, openTaskExecSession } from "../../lib/pmTaskExecSession";
import { taskOrigin } from "../../lib/pm-my-todo";
import { useActorLabel } from "./pmMembers";
import { TaskActivitySection } from "./TaskActivity";
import { RejectDialog } from "./RejectDialog";
import { formatBytes, formatDateTime } from "./taskFormatters";
import { useTaskForm, type TaskForm } from "./useTaskForm";
import { needsHumanReview, TASK_BRIEF_MAX_CHARS } from "../../lib/pm-types";
import {
  resolveTaskTab,
  TASK_EDIT_TAB_I18N,
  visibleTaskTabs,
  type TaskEditTab,
} from "./taskEditTabs";
import type { PmAttachmentMeta, PmDependencyGate, PmTaskResponse } from "../../lib/pm-types";

const TASK_TYPES = ["task", "feature", "bug", "chore", "checkpoint", "milestone"] as const;
const PRIORITIES = ["low", "normal", "high", "urgent"] as const;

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

/**
 * 弹框的**栈**：每一层一个 `TaskDialogPane`，上面那层盖在下面那层上面。
 *
 * 底 → 顶的顺序就是渲染顺序，同一个 z-index 下后者画在上面（与 ConfirmDialog
 * 叠在弹框之上的老办法一致）。父任务那一层**不卸载**，所以它的草稿、标签页
 * 都还在；关掉子任务只是把上面那层摘掉，父任务原样露出来。
 */
export function TaskEditDialog({ onClose }: { onClose: () => void }) {
  const frames = usePmTaskDetailStore((s) => s.frames);
  return (
    <>
      {frames.map((frame, depth) => (
        <TaskDialogPane
          key={frame.key}
          frame={frame}
          depth={depth}
          isTop={depth === frames.length - 1}
          onClose={onClose}
        />
      ))}
    </>
  );
}

function TaskDialogPane({
  frame,
  depth,
  isTop,
  onClose,
}: {
  frame: TaskFrame;
  /** 0 = 最底下那层；越大越靠上。 */
  depth: number;
  /** 只有最上面那层可交互（下面那层被盖住）。 */
  isTop: boolean;
  onClose: () => void;
}) {
  const mode = frame.mode;
  const taskRow = usePmTaskDetailStore((s) => s.rows[frame.key]);
  const detail = taskRow?.detail ?? null;
  const attachments = taskRow?.attachments ?? [];
  const activity = taskRow?.activity ?? [];
  const replying = taskRow?.replying ?? false;
  const uploading = taskRow?.uploading ?? false;
  const error = taskRow?.error ?? null;
  const addReply = usePmTaskDetailStore((s) => s.addReply);
  const refresh = usePmTaskDetailStore((s) => s.refresh);
  const refreshBelowTop = usePmTaskDetailStore((s) => s.refreshBelowTop);
  const uploadAttachment = usePmTaskDetailStore((s) => s.uploadAttachment);
  const deleteAttachment = usePmTaskDetailStore((s) => s.deleteAttachment);
  const pushTask = usePmTaskDetailStore((s) => s.pushTask);
  const pushCreate = usePmTaskDetailStore((s) => s.pushCreate);
  const pop = usePmTaskDetailStore((s) => s.pop);
  const openTask = usePmTaskDetailStore((s) => s.openTask);
  const removeTask = usePmBoardStore((s) => s.removeTask);
  const { t } = useTranslation();

  const isCreate = mode === "create";
  // A persisted row is what unlocks 文件上传 / 提交记录 / 子任务 / 删除 — the two
  // server-keyed tabs are picked by `visibleTaskTabs`, the rest by `detail`.
  const hasRow = !isCreate && !!detail;

  const projectId = frame.projectId ?? detail?.project_id ?? null;
  // ADR-125 D7: 依赖边的上游类型决定这条边能不能"提交即放行"。表单只需要这一个
  // 事实，读一次看板数组、按 id 查即可 —— 不把整棵任务列表塞进表单。
  const boardTasks = usePmBoardStore((s) => s.tasks);
  const upstreamTypeFor = useCallback(
    (id: string) => boardTasks.find((task) => task.id === id)?.type,
    [boardTasks],
  );
  const form = useTaskForm({
    projectId: projectId ?? "",
    initial: isCreate ? null : detail,
    defaultParentId: isCreate ? frame.createParentId : null,
    upstreamTypeFor,
  });
  // `form` is a fresh object every render (the hook returns a literal). Pull out
  // the one stable member the exit path needs, so `leave` / `requestLeave` do
  // not change identity on every keystroke and the ESC listener is not
  // re-subscribed while the user types.
  const resetForm = form.reset;

  const fileInputRef = useRef<HTMLInputElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  // 新建态没有 task id，附件接口按 id 寻址 —— 这里先攒在本地，保存成功、
  // 服务端把 id 交回来之后按顺序补发（`handleSave`）。
  const [pendingFiles, setPendingFiles] = useState<File[]>([]);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [openingExec, setOpeningExec] = useState(false);
  const [confirmDeleteAtt, setConfirmDeleteAtt] = useState<string | null>(null);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  // What to run once the user confirms discarding. Cancelling, closing, and
  // navigating to another row are all navigations away from a dirty form, and
  // each wants a different destination.
  const [pendingDiscard, setPendingDiscard] = useState<(() => void) | null>(null);
  // Which tab is open. The strip is the same chrome as GlobalSearchDialog's,
  // for the same reason: a task carries four kinds of content and stacking all
  // of them made one very long column.
  const [tab, setTab] = useState<TaskEditTab>("basic");

  const creatorName = useActorLabel(detail?.created_by ?? null);

  // 审核条带（批准 / 拒绝）。写的是服务端那一行，和 `TaskStatusMove` 同一个
  // 入口（`boardStore.reviewTask`）—— 不走表单的保存路径，所以有未保存草稿时
  // 点批准也不会把草稿一起提交。成功后重读这一行：状态是服务端派生的，条带
  // 跟着 `needsHumanReview` 自己消失。
  const reviewTask = usePmBoardStore((s) => s.reviewTask);
  const [rejecting, setRejecting] = useState(false);
  const [reviewing, setReviewing] = useState(false);
  const handleReview = useCallback(
    async (approved: boolean, reason?: string) => {
      if (!detail || reviewing) return;
      setReviewing(true);
      try {
        if (await reviewTask(detail.id, approved, reason)) await refresh();
      } finally {
        setReviewing(false);
        setRejecting(false);
      }
    },
    [detail, reviewing, reviewTask, refresh],
  );

  // A different row — or a different mode — is a different surface. Land on
  // 基本信息 and take focus, instead of leaving the reader on 提交记录 of a task
  // they are no longer looking at. Keyed on the row's IDENTITY, so a store
  // refresh (same id, new object) never yanks the open tab away.
  useEffect(() => {
    setTab("basic");
    dialogRef.current?.focus();
  }, [mode, detail?.id]);

  /**
   * The unconditional exit: the form is on its way out, whoever asked for it.
   *
   * Two destinations — jump to another row (`after`), or close THIS box.
   * `reset()` runs on the closing path so an abandoned draft cannot resurrect
   * when the same row is opened again (`useTaskForm` keeps the draft for the
   * row's lifetime); navigation does not need it, because the form re-keys on
   * the new row.
   *
   * Closing a box that sits ON TOP of another one only pops that layer: the
   * box below it stays mounted, so the reader lands back on the parent task
   * with its draft intact. Only the bottom-most box closes the whole stack.
   */
  const leave = useCallback(
    (after?: () => void) => {
      if (after) {
        after();
        return;
      }
      resetForm();
      if (depth > 0) pop();
      else onClose();
    },
    [resetForm, depth, pop, onClose],
  );

  /**
   * Navigate away from the form, asking first when it holds unsaved edits.
   * Without this an accidental ESC or backdrop click ate a half-written task —
   * the old form had no guard at all.
   *
   * The guard is consulted exactly ONCE per exit. The confirm's own button
   * calls `leave()`, never this: routing it back through the guard re-armed the
   * very dialog the user had just accepted (`dirty` is still true at that
   * moment, because discarding IS the act of throwing the draft away), so
   * 放弃修改 did nothing and the only way out was 取消. Acceptance of the
   * confirm *is* the answer to the guard.
   */
  const requestLeave = useCallback(
    (after?: () => void) => {
      if (form.dirty) {
        setPendingDiscard(() => after ?? null);
        setConfirmDiscard(true);
        return;
      }
      leave(after);
    },
    [form.dirty, leave],
  );

  useEffect(() => {
    // Only the topmost box answers ESC — the ones below it are covered.
    if (!isTop) return;
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !form.saving) requestLeave();
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [requestLeave, form.saving, isTop]);

  const handleSave = useCallback(async () => {
    const outcome = await form.save();
    if (!outcome.ok) {
      // The row did not make it: keep the box open with the draft intact, so
      // the user can fix it and try again instead of losing what they typed.
      showToast({
        type: outcome.reason === "title_required" ? "warning" : "error",
        message:
          outcome.reason === "title_required"
            ? t("pm.taskTitleRequired")
            : `${t("pm.task.taskSaveFailed")}: ${outcome.message}`,
      });
      return;
    }
    showToast({ type: "success", message: t("pm.task.taskSaved") });
    if (pendingFiles.length > 0) {
      // 新建态选的文件此刻才拿得到 task id（附件接口按 id 寻址）。任务本身
      // 已经落库，上传失败只报一条错误 —— 不回滚任务，也不把弹框留在这里。
      const failed: string[] = [];
      for (const file of pendingFiles) {
        try {
          await pmApiUploadAttachment(outcome.taskId, file);
        } catch {
          failed.push(file.name);
        }
      }
      if (failed.length > 0) {
        showToast({
          type: "error",
          message: `${t("pm.task.attachmentUploadFailed")}: ${failed.join(", ")}`,
        });
      }
    }
    // 保存成功 → 关闭**这一层**弹框。行已经在服务端了，这一层没有留下的理由；
    // 下面那层（父任务）还在原地，接着干活。栈底那层保存 = 整个关掉。
    resetForm();
    if (depth > 0) {
      // 这一层改的是自己（子任务），但下面那层展示的是父任务，它的数据
      // 可能已经过时（子任务改名 / 状态变了）—— 露出来之前先补一次刷新。
      void refreshBelowTop();
      pop();
    } else onClose();
  }, [form, resetForm, depth, pop, onClose, refreshBelowTop, t, pendingFiles]);

  const handleDelete = useCallback(async () => {
    if (!detail) return;
    setConfirmDelete(false);
    const parentId = detail.parent_id;
    try {
      // `boardStore.removeTask` only edits the local board — the row is gone
      // once the server says so, and its children go with it (cascade).
      await deleteTask(detail.id, { cascade: true });
      removeTask(detail.id);
      showToast({ type: "success", message: t("pm.task.taskDeleted") });
      // Landing matters: deleting a child from inside its parent's box should
      // leave the parent open, not drop the reader onto the board.
      if (depth > 0) {
        // 子任务没了，父任务的「关联任务」里那棵树也变了 —— 父层露出来之前
        // 先刷新它，否则用户看到的是一棵还挂着已删子任务的旧树。
        void refreshBelowTop();
        pop();
      } else if (parentId) openTask(parentId);
      else onClose();
    } catch (e) {
      showToast({
        type: "error",
        message: t("pm.task.deleteFailed", {
          error: e instanceof Error ? e.message : String(e),
        }),
      });
    }
  }, [detail, removeTask, openTask, depth, pop, onClose, refreshBelowTop, t]);

  /**
   * 底栏的「查看执行」：解析这条任务的执行 session 并切过去。
   *
   * 走 `requestLeave` 而不是自己 `onClose` —— 表单里有未保存的改动时，跳去
   * 执行面同样是一次"离开"，该由同一道闸门问一次；确认后被接受的草稿逻辑
   * 与取消 / ESC 完全一致。跳转失败（解析不到 / session 已删）时**不**离开，
   * 弹框留着，用户正好看到那句提示。
   */
  const handleOpenExec = useCallback(async () => {
    if (!detail || openingExec) return;
    const containerId = detail.project_id || detail.workflow_id;
    if (!containerId) return;
    setOpeningExec(true);
    try {
      const result = await openTaskExecSession(containerId, detail.id);
      if (result === "gone") {
        showToast({ type: "info", message: t("chatView.execSessionGone") });
      } else if (result === "not_found") {
        showToast({ type: "info", message: t("pm.review.execNotFound") });
      }
    } catch {
      showToast({ type: "error", message: t("pm.review.execNotFound") });
    } finally {
      setOpeningExec(false);
    }
  }, [detail, openingExec, t]);

  const handleUpload = useCallback(
    async (file: File) => {
      // 新建态：没有行可挂，先放进待上传清单，保存时一起发。
      if (isCreate) {
        setPendingFiles((prev) => [...prev, file]);
        return;
      }
      const meta = await uploadAttachment(file);
      showToast({
        type: meta ? "success" : "error",
        message: meta ? t("pm.task.attachmentUploaded") : t("pm.task.attachmentUploadFailed"),
      });
    },
    [isCreate, uploadAttachment, t],
  );

  const handleDeleteAttachment = useCallback(
    async (aid: string) => {
      setConfirmDeleteAtt(null);
      const ok = await deleteAttachment(aid);
      if (!ok) showToast({ type: "error", message: t("pm.task.attachmentDeleteFailed") });
    },
    [deleteAttachment, t],
  );

  // 给当前行加子任务：在这一层**上面**再开一张新建表单，并预设父任务。
  // 它是一次"离开脏表单"的导航，所以走同一个守卫。
  const addSubtask = useCallback(() => {
    if (!detail) return;
    requestLeave(() =>
      pushCreate({ projectId: detail.project_id, parentId: detail.id }),
    );
  }, [detail, requestLeave, pushCreate]);

  // Which tabs this form can fill (a server fact, see `visibleTaskTabs`), and
  // where the open tab lands if the strip changes underneath it.
  const tabs = visibleTaskTabs(hasRow, isCreate);
  const activeTab = resolveTaskTab(tab, tabs);

  // The row the panels may speak about. `detail` alone is not it: 新建任务 can be
  // opened while a row is still cached (the store keeps the last detail), and a
  // NEW task has no children, no timeline and no audit line — printing the old
  // row's would be a lie about the row being written.
  const row = hasRow ? detail : null;

  // Portaled to `document.body`: this is a viewport-fixed modal, but the
  // pill-radius rule is scoped by ANCESTOR (`:root.radius-pill … :not(
  // .flat-surface *)` in styles/globals.css). Hosted by a Tasks panel inside
  // the workspace explorer's `flat-surface` subtree, this same dialog came out
  // with square-ish buttons while the copy opened from the projects view kept
  // its capsules. One dialog, one home — the body.
  return createPortal(
    <>
      <div
        className="fixed inset-0 flex items-center justify-center"
        // 上层盖下层：同 z-index 下靠渲染顺序，但写明确更省心。
        //
        // z-30 段（30 + depth）是**刻意低于** ConfirmDialog 的 z-50：本弹框
        // 自己会弹 ConfirmDialog（删除确认 / 放弃修改），那个确认框必须压在
        // 弹框之上。原实现用 z-50，结果子任务层（depth=1 → 51）的确认框
        // 被自己的弹框盖住，用户点「删除」什么也看不见。
        style={{ zIndex: 30 + depth }}
      >
        {/* House pattern (MemberManagerDialog, ConfirmDialog): a separate
            overlay layer with onClick, so a click that starts inside the panel
            and ends outside does not close the form over the user's draft.
            只有最上面那层铺遮罩：下面那层已经被这一层的遮罩盖住了，再铺一层
            只是把看板压得更黑。 */}
        {isTop && (
          <div className={DIALOG_BACKDROP_CLASS} onClick={() => requestLeave()} />
        )}
        <div
          ref={dialogRef}
          tabIndex={-1}
          role="dialog"
          // 只有栈顶是真的模态：下面那层虽然还看得见（上移 24px 露一条边），
          // 但它的遮罩已经被栈顶那层接管，不该再声称 aria-modal 抢焦点。
          aria-modal={isTop}
          // 键盘同理：`inert` 让下面那层不可聚焦 —— 遮罩只拦了鼠标，
          // Tab 键原本能钻进被盖住的父任务表单里。
          inert={!isTop}
          aria-labelledby={`pm-edit-task-title-${frame.key}`}
          // Fixed height: the box never resizes when sections appear or when
          // the reader jumps to a child row.
          className={cn(
            DIALOG_SHEET_CLASS,
            DIALOG_EDITOR_SIZE_CLASS,
            "flex w-full max-w-[640px] flex-col overflow-hidden outline-none",
          )}
          // The stack fans out downwards: every layer sits a little lower than
          // the one below, so the box underneath stays visible instead of
          // being hidden edge-to-edge behind its child.
          style={depth > 0 ? { transform: `translateY(${depth * 24}px)` } : undefined}
        >
          {/* 头部只有身份 + 关闭。行级动作（状态流转 / 删除）是这一行的属性，
              归 基本信息 的元信息条，见 `BasicInfoTab`。 */}
          <header className="flex shrink-0 items-center justify-between gap-2 border-b border-border-divider px-5 py-3 min-h-[var(--ui-dialog-zone-h)]">
            <h3 id={`pm-edit-task-title-${frame.key}`} className="min-w-0 truncate text-sm font-semibold">
              {isCreate ? t("pm.newTask") : t("pm.task.edit")}
            </h3>
            <button
              type="button"
              onClick={() => requestLeave()}
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-sm text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary dark:hover:bg-[var(--color-accent)]/15"
              aria-label={t("common.close")}
            >
              ×
            </button>
          </header>

          {/* Tab strip — the same shell as GlobalSearchDialog's Zone 2: a
              fixed-height, divider-separated row that never scrolls, directly
              under the title. 关联任务 / 文件上传 / 提交记录 used to be stacked in
              one column below the fields, which is what made this box a very
              long scroll. Height stays fixed (`h-[600px]`), so switching tabs
              never resizes the dialog. */}
          <div
            role="tablist"
            className="flex shrink-0 items-center justify-center gap-1 border-b border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]"
          >
            {tabs.map((key) => (
              <button
                key={key}
                id={`task-tab-${key}`}
                type="button"
                role="tab"
                aria-selected={activeTab === key}
                aria-controls="task-tabpanel"
                data-testid={`task-tab-${key}`}
                onClick={() => setTab(key)}
                className={`rounded-full px-3 py-1.5 text-xs font-medium transition-colors ${
                  activeTab === key
                    ? "bg-surface-hover text-text"
                    : "text-text-tertiary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                }`}
              >
                {t(TASK_EDIT_TAB_I18N[key])}
              </button>
            ))}
          </div>

          {/* 一个标签页的内容区，滚动归它自己 */}
          <OverlayScrollbar fill="flex" className="px-5 py-4">
            {/* One panel, swapped by the strip above: `aria-labelledby` points
                at whichever tab owns the body right now. */}
            {/* gap-3 instead of space-y-3, plus min-h-full: the panel is the
                column 基本信息 fills, so its 描述 field can absorb the height the
                fixed box has left over. Other tabs keep their natural height
                (children do not grow without `flex-1`). */}
            <div
              id="task-tabpanel"
              role="tabpanel"
              aria-labelledby={`task-tab-${activeTab}`}
              className="flex min-h-full flex-col gap-3"
            >
              {/* A load failure is a fact about the ROW, not about one tab, so
                  it sits above the tab body and stays visible on every tab. */}
              {error && (
                <div className="rounded-md bg-warning-surface px-3 py-2 text-xs text-warning-quiet">
                  {error}
                  <button
                    type="button"
                    onClick={() => void refresh()}
                    className="ml-2 font-medium underline"
                  >
                    {t("common.retry")}
                  </button>
                </div>
              )}

              {activeTab === "basic" && (
                <BasicInfoTab
                  form={form}
                  row={row}
                  creatorName={creatorName}
                  onMoved={() => void refresh()}
                  reviewing={reviewing}
                  onApprove={() => void handleReview(true)}
                  onReject={() => setRejecting(true)}
                />
              )}

              {activeTab === "related" && (
                <RelatedTasksTab
                  form={form}
                  row={row}
                  onOpenTask={(id) => requestLeave(() => pushTask(id))}
                  onAddSubtask={addSubtask}
                />
              )}

              {/* 文件上传 / 提交记录 只对已落盘的行开放（`visibleTaskTabs`
                  已经把这两个标签从新建表单里摘掉了），`row` 只是空值收窄。 */}
              {activeTab === "files" && (row || isCreate) && (
                <Attachments
                  attachments={attachments}
                  uploading={uploading}
                  fileInputRef={fileInputRef}
                  onUpload={handleUpload}
                  onDelete={(aid) => setConfirmDeleteAtt(aid)}
                  pending={isCreate ? pendingFiles : undefined}
                  onRemovePending={(index) =>
                    setPendingFiles((prev) => prev.filter((_, i) => i !== index))
                  }
                />
              )}

              {activeTab === "submissions" && row && (
                <TaskActivitySection
                  activity={activity}
                  attachments={attachments}
                  replying={replying}
                  onReply={addReply}
                />
              )}
            </div>
          </OverlayScrollbar>

          {/* 底部：危险动作在最左（远离 保存），表单提交在右。
              状态流转是这一行的属性，落在 基本信息 的「状态」字段里；删除是整个
              对话框里唯一能毁掉这一行的动作，所以它留在最远的一角。 */}
          <footer className="flex shrink-0 items-center gap-2 border-t border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]">
            {hasRow && (
              // Solid red + white text, the same weight as the review strip's
              // 拒绝 on a task card. The footer's other two buttons are a
              // neutral 取消 and the accent 保存, so 删除 must not read as a
              // third equal-weight action: a tinted outline did exactly that.
              <button
                type="button"
                onClick={() => setConfirmDelete(true)}
                className="inline-flex items-center justify-center gap-1 rounded-md bg-danger-solid px-3 py-1.5 text-xs font-medium text-white hover:bg-danger-solid"
              >
                <Trash2 className="h-3 w-3" aria-hidden />
                {t("pm.task.delete")}
              </button>
            )}
            {/* 删除右边、离 保存 最远的那一段：这颗不决定任务去哪，只回答
                "它干了什么"。只在有执行 session 的三态上出现（与看板卡片同一
                个判断，`canViewExecSession`），安静的文字按钮 —— 底栏的重量
                分配是 实心红删除 | 安静查看 …… 安静取消 | 强调保存。 */}
            {hasRow &&
              detail &&
              canViewExecSession(detail.status) &&
              (detail.project_id || detail.workflow_id) && (
              <button
                type="button"
                onClick={() => requestLeave(() => void handleOpenExec())}
                disabled={openingExec}
                className="inline-flex items-center justify-center gap-1 rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 disabled:opacity-50 dark:hover:bg-[var(--color-accent)]/15"
              >
                <Play className="h-3 w-3" aria-hidden />
                {t("pm.review.openExec")}
              </button>
            )}
            <div className="flex-1" />
            <button
              type="button"
              onClick={() => requestLeave()}
              disabled={form.saving}
              className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 disabled:opacity-50 dark:hover:bg-[var(--color-accent)]/15"
            >
              {t("common.cancel")}
            </button>
            <button
              type="button"
              onClick={() => void handleSave()}
              disabled={form.saving}
              className="rounded-md btn-accent px-4 py-1.5 text-xs font-medium disabled:opacity-50"
            >
              {form.saving ? t("common.saving") : t("pm.task.save")}
            </button>
          </footer>
        </div>
      </div>

      {/* ConfirmDialog 只在**栈顶**这一层渲染。
          它是 `fixed inset-0 z-50`，浮在所有层之上 —— 父层那一份会被用户
          直接点到（遮罩拦不住它，因为它在遮罩之上），于是「我在删子任务」
          实际触发的是**父任务**的删除确认。栈只有一层时下面这段恒为真，
          行为与改动前一致。 */}
      {isTop && hasRow && detail && (
        <ConfirmDialog
          open={confirmDelete}
          title={t("pm.task.deleteTaskTitle")}
          message={`${t("pm.task.deleteTaskCascadeDesc")} "${detail.title}"?`}
          confirmLabel={t("common.delete")}
          destructive
          onConfirm={() => void handleDelete()}
          onCancel={() => setConfirmDelete(false)}
        />
      )}

      {/* 拒绝的理由（`_comment`）只在这条路径上收得到 —— 卡片上那颗「拒绝」
          一直有，弹框里以前没有，于是从弹框拒绝就写不进理由。 */}
      {isTop && hasRow && detail && (
        <RejectDialog
          open={rejecting}
          taskTitle={detail.title}
          onConfirm={(reason) => void handleReview(false, reason)}
          onCancel={() => setRejecting(false)}
        />
      )}

      {isTop && (
        <ConfirmDialog
          open={!!confirmDeleteAtt}
          title={t("pm.task.deleteAttachmentTitle")}
          message={t("pm.task.deleteAttachmentDesc")}
          confirmLabel={t("common.delete")}
          destructive
          onConfirm={() => {
            if (confirmDeleteAtt) void handleDeleteAttachment(confirmDeleteAtt);
          }}
          onCancel={() => setConfirmDeleteAtt(null)}
        />
      )}

      {isTop && (
        <ConfirmDialog
          open={confirmDiscard}
          title={t("pm.task.discardChangesTitle")}
          message={t("pm.task.discardChangesDesc")}
          confirmLabel={t("pm.task.discardChangesConfirm")}
          destructive
          onConfirm={() => {
            // Acceptance IS the answer to the dirty guard: leave directly.
            // Bouncing back through `requestLeave` re-opened this dialog, because
            // `dirty` is still true at this instant (discarding is exactly what
            // makes it false), so 放弃修改 looked like it did nothing.
            const after = pendingDiscard;
            setConfirmDiscard(false);
            setPendingDiscard(null);
            leave(after ?? undefined);
          }}
          onCancel={() => {
            setConfirmDiscard(false);
            setPendingDiscard(null);
          }}
        />
      )}
    </>,
    document.body,
  );
}

// ── Tab panels ────────────────────────────────────────────────────────

/**
 * 基本信息 — the task's own fields, plus the audit block the server owns.
 *
 * Read-only server facts (creator, timestamps, a failed dispatch) live with
 * the editable fields on purpose: they are what the editor needs in front of
 * them while editing, and a separate 详情 tab would put a row's facts one click
 * away from the fields they explain.
 */
function BasicInfoTab({
  form,
  row,
  creatorName,
  onMoved,
  reviewing,
  onApprove,
  onReject,
}: {
  form: TaskForm;
  row: PmTaskResponse | null;
  creatorName: string | null;
  /** 状态流转写的是服务端那一行，不走表单的保存路径。 */
  onMoved: () => void;
  /** 审核请求在路上（防连点）。 */
  reviewing: boolean;
  onApprove: () => void;
  /** 打开拒绝理由弹层（`RejectDialog` 在弹框那一层渲染）。 */
  onReject: () => void;
}) {
  const { t } = useTranslation();
  // 任务属于哪个项目 / 哪条工作流：待办里打开的行没有容器上下文（列表和卡片
  // 上那枚徽章是列表的事），所以这个事实也得在对话框里说一次。查不到（索引
  // 没加载 / 容器已删）就不印，不画 UUID。
  const projects = usePmProjectStore((s) => s.projects);
  const workflows = usePmWorkflowStore((s) => s.workflows);
  const origin = useMemo(
    () => (row ? taskOrigin(row, projects, workflows) : null),
    [row, projects, workflows],
  );
  const [retrying, setRetrying] = useState(false);
  // 放弃派发后的人工出口：只重置派发代次，任务仍是 pending，扫描器下一个
  // tick 会重新投递。以前唯一的解封办法是把状态改出去再改回来（改状态确实
  // 结束代次），但那一来任务已离开 pending，扫描器反而看不到它。
  const retryDispatch = useCallback(async () => {
    if (!row) return;
    setRetrying(true);
    try {
      await retryTaskDispatch(row.id);
      showToast({ type: "success", message: t("pm.task.dispatchRetried") });
      onMoved();
    } catch (e) {
      showToast({
        type: "error",
        message: t("pm.task.dispatchRetryFailed", {
          error: e instanceof Error ? e.message : String(e),
        }),
      });
    } finally {
      setRetrying(false);
    }
  }, [row, onMoved, t]);
  // A column, not a stack of margins: 描述 takes whatever height is left in the
  // fixed-height box (≈30px slack when editing, ≈75px when creating), so the
  // form ends at the footer instead of leaving a dead strip above it.
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      {row && (
        // 只印"改不了的服务端事实"（创建人/时间、派发失败原因）。类型 / 优先级
        // / 状态 的可编辑控件就在下面的字段行里，同一件事印两遍只会让人疑惑
        // 哪一处才是当前值。
        <div
          data-testid="task-audit"
          className="rounded-md bg-surface-subtle px-3 py-2 text-11 text-text-tertiary"
        >
          <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
            {origin && (
              <>
                <span data-testid="task-origin">
                  {t("pm.task.origin")}{" "}
                  <span aria-hidden>{origin.kind === "workflow" ? "⚙" : "📁"}</span>{" "}
                  {origin.label}
                </span>
                <span aria-hidden>·</span>
              </>
            )}
            <span>
              {t("pm.task.createdBy")} {creatorName ?? "—"}
            </span>
            <span aria-hidden>·</span>
            <span>{formatDateTime(row.created_at)}</span>
            <span aria-hidden>·</span>
            <span>
              {t("pm.task.updated")} {formatDateTime(row.updated_at)}
            </span>
            {/* 裁决就在这一行的右端：这条任务现在等的是一个决定，而决定它需要
                的信息（谁建的、什么时候建/改的、下面九个字段）全在这个页上。
                以前弹框里没有这两颗按钮，唯一的门是「状态」下拉里的伪选项，而且
                只对 pending + review_status=pending 出现 —— submitted 的行看起来
                完全无从下手。语义照抄看板卡片：批准 accent-strong，拒绝
                danger-solid 并走 RejectDialog 收理由（`_comment`）。 */}
            {needsHumanReview(row) && (
              <>
                <div className="flex-1" />
                <button
                  type="button"
                  disabled={reviewing}
                  onClick={onApprove}
                  className="rounded bg-accent-strong px-2 py-0.5 text-11 font-medium text-white transition-[filter] hover:brightness-90 disabled:cursor-not-allowed disabled:opacity-40"
                >
                  ✓ {t("pm.review.approve")}
                </button>
                <button
                  type="button"
                  disabled={reviewing}
                  onClick={onReject}
                  className="rounded bg-danger-solid px-2 py-0.5 text-11 font-medium text-white disabled:cursor-not-allowed disabled:opacity-40"
                >
                  ✗ {t("pm.review.reject")}
                </button>
              </>
            )}
          </div>
          {/* A dispatch failure is a durable task fact — surfacing it here is
              the only place a stuck row explains itself. */}
          {row.status === "pending" && !row.dispatched_at && row.dispatch_error && (
            <div className="mt-1.5 rounded bg-warning-surface-hover px-2 py-1 text-warning-quiet">
              {row.dispatch_attempts >= 5
                ? t("pm.task.dispatchAbandoned", { error: row.dispatch_error })
                : t("pm.task.dispatchFailed", {
                    attempts: row.dispatch_attempts,
                    error: row.dispatch_error,
                  })}
              {/* 放弃之后扫描器不再看这张任务，人得有一个自己的按钮把它放回
                  候选集（服务端只重置代次，状态不动）。还在退避期内（<5 次）
                  不给按钮：那时候扫描器本来就会自己重试。 */}
              {row.dispatch_attempts >= 5 && (
                <button
                  type="button"
                  disabled={retrying}
                  onClick={() => void retryDispatch()}
                  className="ml-2 font-medium underline disabled:opacity-50"
                >
                  {retrying ? t("pm.task.dispatching") : t("pm.task.dispatchRetry")}
                </button>
              )}
            </div>
          )}
          {/* 未排期 = 没有开始时间 = 扫描器不派发（fail-closed）。清掉了开始
              时间的任务在这里必须自己说出来,否则它和"等扫描器"长得一样。 */}
          {row.status === "pending" && !row.dispatched_at && !row.start_at && (
            <p className="mt-1.5">{t("pm.task.unscheduled")}</p>
          )}
        </div>
      )}

      <Field label={t("pm.task.title")} required>
        <StyledInput
          value={form.values.title}
          onChange={(e) => form.setTitle(e.target.value)}
          placeholder={t("pm.taskTitlePlaceholder")}
          autoFocus
        />
      </Field>

      {/* 分类三件一行（满行），负责人 + 两个日期一行（满行）。
          不留半行空档、也不靠"把日期拉宽"来填空：日期只有 10 个字符，拉宽
          只是把空白从行尾挪进输入框里。
          状态流转坐进这一行：它跟类型 / 优先级一样是"这条任务现在是什么"，
          而且 3 + 3 正好两行排满。新建时还没有行，就只剩两个格子。 */}
      <div
        data-testid="row-what"
        className={cn("grid gap-3", row ? "grid-cols-3" : "grid-cols-2")}
      >
        <Field label={t("pm.task.type")}>
          <Dropdown
            value={form.values.type}
            onChange={(v) => form.setType(v as (typeof TASK_TYPES)[number])}
            options={TASK_TYPES.map((tt) => ({ value: tt, label: t(TYPE_I18N[tt]) }))}
          />
        </Field>
        <Field label={t("pm.task.priority")}>
          <Dropdown
            value={form.values.priority}
            onChange={(v) => form.setPriority(v as (typeof PRIORITIES)[number])}
            options={PRIORITIES.map((p) => ({ value: p, label: t(PRIORITY_I18N[p]) }))}
          />
        </Field>

        {/* 状态：立刻写服务端那一行（看板拖拽不是唯一路径）。它长得像表单字段，
            但不经过 保存 —— 选完就落定。终态（已取消）自己没有合法流转，
            TaskStatusMove 会返回 null，这一格留空。 */}
        {row && (
          <Field label={t("pm.task.status")}>
            <TaskStatusMove task={row} onMoved={onMoved} />
          </Field>
        )}
      </div>

      <div data-testid="row-when" className="grid grid-cols-3 gap-3">
        <Field label={t("pm.task.assignee")}>
          {form.hasMembers ? (
            <Dropdown
              value={form.values.assignee}
              onChange={form.setAssignee}
              options={form.assigneeOptions}
              // 空值必须**可再选**：一旦指派了负责人，没有这一行就再也回不到
              // 未指派 —— 服务端 `assignee: null` 明明是可表达的合法状态。
              placeholder={{ value: "", label: t("pm.task.unassigned"), selectable: true }}
            />
          ) : (
            <p className="rounded-md border border-dashed border-border-strong px-2 py-1.5 text-11 text-text-tertiary">
              {t("pm.assigneeNoMembersHint")}
            </p>
          )}
        </Field>

        {/* 用组件库的 DateTimePicker，不用原生 `<input type="date">`：原生弹层由
            WebView2 自己绘制（不属页面 DOM，CSS 管不到），箭头尺寸和底部按钮的
            底色都失控，也正是"看着业余"的来源。宽度跟这一行的其他格子对齐。 */}
        <Field label={t("pm.task.startDate")}>
          <DateTimePicker value={form.values.startAt} onChange={form.setStartAt} />
        </Field>
        <Field label={t("pm.task.dueDate")}>
          <DateTimePicker value={form.values.dueAt} onChange={form.setDueAt} />
        </Field>
      </div>

      {/* 审批人：谁验收这个任务的提交。空值 = 跟随容器 owner，所以它和负责人
          同一行语义、不同一行排版（这一行只有它一格，是为了和上面那一行的
          负责人对齐，而不是留白给未来的字段）。 */}
      <div data-testid="row-reviewer" className="grid grid-cols-3 gap-3">
        <Field label={t("pm.task.reviewer")}>
          {form.reviewerOptions.length > 0 ? (
            <Dropdown
              value={form.values.reviewerId}
              onChange={form.setReviewer}
              options={form.reviewerOptions}
              // 同上，而且这一行是**默认值本身**：清空 = 跟随容器 owner。
              // 做成不可选就等于"选过一次显式审批人后，默认值再不可达"。
              placeholder={{ value: "", label: t("pm.task.reviewerDefault"), selectable: true }}
            />
          ) : (
            <p className="rounded-md border border-dashed border-border-strong px-2 py-1.5 text-11 text-text-tertiary">
              {t("pm.task.reviewerNoHumansHint")}
            </p>
          )}
        </Field>
      </div>

      <Field label={t("pm.task.description")} className="flex min-h-0 flex-1 flex-col">
        <StyledTextarea
          value={form.values.description}
          onChange={(e) => form.setDescription(e.target.value)}
          rows={5}
          /** 上限与服务端同一道闸（`store/rules.rs` BRIEF_MAX_CHARS）：这段文本会
           *  被派发扫描器原样变成执行者收到的消息，写不完的东西该停在输入框，
           *  而不是停在保存失败的 400 上。计数器按 UTF-16 码元计（与 HTML
           *  `maxLength` 同一把尺），服务端按码点计——所以前端永远不会放行一个
           *  服务端会拒的长度。 */
          maxLength={TASK_BRIEF_MAX_CHARS}
          placeholder={t("pm.task.descriptionPlaceholder")}
          // 撑满这一列剩下的高度：死空间变成书写区，5 行作保底。
          className="min-h-[7.5rem] flex-1 resize-none"
        />
        <span className="mt-1 self-end text-11 tabular-nums text-text-tertiary">
          {form.values.description.length}/{TASK_BRIEF_MAX_CHARS}
        </span>
      </Field>
    </div>
  );
}

/**
 * 关联任务 — everything on this tab is "another task": the parent this row
 * hangs from, the tasks it depends on, and the children hanging from it.
 *
 * 依赖 lives here rather than on 基本信息 because it is a relation, not a field
 * of this row, and because it is the one section that grows without bound (a
 * checkbox per candidate task) — exactly what made the single column unusable.
 */
function RelatedTasksTab({
  form,
  row,
  onOpenTask,
  onAddSubtask,
}: {
  form: TaskForm;
  row: PmTaskResponse | null;
  onOpenTask: (id: string) => void;
  onAddSubtask: () => void;
}) {
  const { t } = useTranslation();
  // 候选集是这一棵树里的一块，不是一袋条目 —— 直接读看板那一份数组（和
  // SubtaskTree 同源，不额外发请求），排除规则在 `lib/taskTree` 里。
  const tasks = usePmBoardStore((s) => s.tasks);
  const selfId = row?.id ?? null;
  // ADR-125: the unlock condition is a per-edge property. The picker draws one
  // chip per edge and needs the gate by id, so flatten it here instead of
  // teaching the picker about the form's array shape.
  const gates = useMemo(
    () =>
      Object.fromEntries(
        form.values.dependsOn.map((d) => [d.id, d.gate]),
      ) as Record<string, PmDependencyGate>,
    [form.values.dependsOn],
  );
  return (
    <>
      <Field label={t("pm.task.parentTask")}>
        <ParentTaskPicker
          tasks={tasks}
          selfId={selfId}
          value={form.values.parentId}
          onChange={form.setParentId}
        />
      </Field>

      <Field label={t("pm.task.dependencies")}>
        <DependencyPicker
          tasks={tasks}
          selfId={selfId}
          selected={form.values.dependsOn.map((d) => d.id)}
          gates={gates}
          onToggle={form.toggleDependency}
          onToggleGate={form.setDependencyGate}
        />
      </Field>

      {/* Children need a parent id, so this is the one block a NEW task cannot
          fill: the tab stays (parent + dependencies are create-time fields),
          the list does not. */}
      {row ? (
        <div className="pt-1">
          <SectionDivider label={t("pm.task.subtasks")} />
          <SubtaskTree rootId={row.id} onSelect={onOpenTask} />
          <button
            type="button"
            onClick={onAddSubtask}
            className="mt-2 w-full rounded-md border border-dashed border-border-strong px-3 py-1.5 text-xs text-text-tertiary hover:border-[var(--color-accent)] hover:text-[var(--color-accent)]"
          >
            + {t("pm.task.addSubtask")}
          </button>
        </div>
      ) : (
        <p className="text-xs text-text-tertiary">{t("pm.task.subtasksNeedRow")}</p>
      )}
    </>
  );
}

// ── Sections ──────────────────────────────────────────────────────────

function SectionDivider({ label }: { label: string }) {
  return (
    <div className="flex items-center gap-2 pt-1">
      <span className="text-11 font-medium uppercase tracking-wide text-text-tertiary">{label}</span>
      <span className="h-px flex-1 bg-border-divider" />
    </div>
  );
}

function Attachments({
  attachments,
  uploading,
  fileInputRef,
  onUpload,
  onDelete,
  pending,
  onRemovePending,
}: {
  attachments: PmAttachmentMeta[];
  uploading: boolean;
  fileInputRef: React.RefObject<HTMLInputElement | null>;
  onUpload: (file: File) => void | Promise<void>;
  onDelete: (aid: string) => void;
  /** 新建态：已选、还没上传的文件（没有 task id 可寻址）。 */
  pending?: File[];
  onRemovePending?: (index: number) => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="space-y-2">
      <div className="flex items-center gap-2">
        <button
          type="button"
          disabled={uploading}
          onClick={() => fileInputRef.current?.click()}
          className="inline-flex items-center gap-1.5 rounded-md border border-border-strong bg-surface px-2.5 py-1.5 text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 disabled:cursor-not-allowed disabled:opacity-50 dark:hover:bg-[var(--color-accent)]/15"
        >
          <span aria-hidden>⬆</span>
          {uploading ? t("pm.task.uploading") : t("pm.task.uploadAttachment")}
        </button>
        <input
          ref={fileInputRef}
          type="file"
          className="hidden"
          aria-label={t("pm.task.uploadAttachment")}
          onChange={async (e) => {
            const file = e.target.files?.[0];
            e.target.value = "";
            if (!file) return;
            await onUpload(file);
          }}
        />
      </div>

      {pending && pending.length > 0 && (
        <ul className="flex flex-wrap gap-1.5">
          {pending.map((file, index) => (
            <li
              key={`${file.name}-${index}`}
              className="flex items-center gap-1 rounded-md border border-border-outer bg-panel-block px-2 py-1 text-11 text-text-secondary"
            >
              <span className="max-w-[180px] truncate">{file.name}</span>
              <span className="text-9 text-text-tertiary">{formatBytes(file.size)}</span>
              <button
                type="button"
                aria-label={t("pm.task.deleteAttachment")}
                title={t("pm.task.deleteAttachment")}
                onClick={() => onRemovePending?.(index)}
                className="text-text-tertiary hover:text-danger-icon"
              >
                ✕
              </button>
            </li>
          ))}
        </ul>
      )}

      {attachments.length === 0 && (pending?.length ?? 0) === 0 ? (
        <p className="text-xs text-text-tertiary">{t("pm.task.noAttachments")}</p>
      ) : (
        <ul className="grid grid-cols-3 gap-2">
          {attachments.map((att) => (
            <li
              key={att.id}
              className="group relative overflow-hidden rounded-md border border-border-outer bg-panel-block"
            >
              {att.kind === "image" ? (
                <a href={attachmentUrl(att.id)} target="_blank" rel="noreferrer">
                  <img
                    src={attachmentUrl(att.id, { thumb: true })}
                    alt={att.filename}
                    className="h-20 w-full object-cover"
                    loading="lazy"
                  />
                </a>
              ) : (
                <a
                  href={attachmentUrl(att.id, { download: true })}
                  className="flex h-20 flex-col items-center justify-center gap-0.5 text-text-tertiary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                >
                  <span className="text-lg" aria-hidden>📄</span>
                  <span className="max-w-full truncate px-1 text-10">{att.filename}</span>
                </a>
              )}
              {/* opacity (not conditional render) keeps the control focusable */}
              <button
                type="button"
                aria-label={t("pm.task.deleteAttachment")}
                title={t("pm.task.deleteAttachment")}
                onClick={() => onDelete(att.id)}
                className="absolute right-1 top-1 flex h-5 w-5 items-center justify-center rounded-full bg-black/50 text-10 text-white opacity-0 transition-opacity hover:bg-danger-solid focus-visible:opacity-100 group-hover:opacity-100"
              >
                ✕
              </button>
              <div className="px-1.5 py-1 text-9 text-text-tertiary">
                <span className="block truncate">{att.filename}</span>
                <span>{formatBytes(att.size)}</span>
              </div>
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
  children: React.ReactNode;
  /** Extra classes on the wrapper — 描述 uses it to become the growing row. */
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
