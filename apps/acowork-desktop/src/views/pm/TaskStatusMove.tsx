/**
 * TaskStatusMove — 任务弹框「状态」字段里的状态流转控件。
 *
 * 看板拖拽是改状态的主路径，但不是唯一路径：有的视图里卡片不可拖（只读
 * 视图、移动端），而拖卡片本身也是一个需要鼠标精确操作的动作 —— 用户只想
 * 改一个状态时，弹框里必须有一条等价的路径，否则"改状态"就只剩一个口子。
 *
 * 合法目标是服务端 `validate_transition`
 * （`core/acowork-pm/src/store/tree.rs:570`）的镜像：客户端只列服务端会
 * 接受的流转，服务端才是唯一裁决者（`PATCH /tasks/{tid}` 的 `status`）。
 * 拖拽能到达的四个主列（待办 / 进行中 / 已提交 / 已完成）都在里面，另外
 * 还能取消、能回退 —— 这两条拖拽给不了。
 *
 * 开工前没有闸门（ADR-125 D5）：Agent 新建的任务创建即进 `in_progress`，
 * `pending` 的下拉里就只列服务端会接受的流转。这里曾经有一个"批准"伪选项
 * （创建审批的残留），它的审批动作在新状态机下已是非法转移
 * （`pending → done`），留着只会给存量脏行一个必然失败的按钮。
 */
import { useCallback, useMemo, useState } from "react";
import { usePmBoardStore } from "../../stores/pm/boardStore";
import { useTranslation } from "../../i18n/useTranslation";
import { Dropdown } from "../../components/common/Dropdown";
import { showToast } from "../../components/common/ToastProvider";
import type { PmTaskResponse, TaskStatus } from "../../lib/pm-types";

const STATUS_I18N: Record<TaskStatus, string> = {
  pending: "pm.board.pending",
  in_progress: "pm.board.inProgress",
  submitted: "pm.board.submitted",
  done: "pm.board.done",
  rejected: "pm.board.rejected",
  cancelled: "pm.board.cancelled",
};

/**
 * 服务端 `validate_transition` 的镜像。
 *
 * 客户端只负责"不给出服务端会拒绝的选项"，最终裁决在服务端
 * （`PmError::InvalidStateTransition`）。
 */
export const STATUS_TRANSITIONS: Record<TaskStatus, TaskStatus[]> = {
  pending: ["in_progress", "rejected", "cancelled"],
  in_progress: ["pending", "submitted", "cancelled"],
  submitted: ["done", "rejected"],
  done: ["in_progress"],
  rejected: ["pending", "in_progress", "cancelled"],
  cancelled: [],
};

interface TaskStatusMoveProps {
  /** 服务端那一行（状态、审核状态都是服务端的）。 */
  task: PmTaskResponse;
  /** 状态落定后调用 —— 让弹框重新读一次该行（状态是服务端派生的）。 */
  onMoved: () => void;
}

export function TaskStatusMove({ task, onMoved }: TaskStatusMoveProps) {
  const { t } = useTranslation();
  const moveTask = usePmBoardStore((s) => s.moveTask);
  const [busy, setBusy] = useState(false);
  // 选完之后回到 ""：控件回到"当前状态"的显示，提示"已经生效了"。
  const [picked, setPicked] = useState("");

  const options = useMemo(
    () =>
      STATUS_TRANSITIONS[task.status].map((s) => ({
        value: s,
        label: t(STATUS_I18N[s]),
      })),
    [task.status, t],
  );

  const handle = useCallback(
    async (value: string) => {
      setPicked("");
      // 重新选中了当前状态（占位项）：什么也不做。
      if (!value || busy) return;
      setBusy(true);
      try {
        const ok = await moveTask(task.id, value as TaskStatus);
        if (!ok) return;
        showToast({
          type: "success",
          message: `${t("pm.task.moveTo")} ${t(STATUS_I18N[value as TaskStatus])}`,
        });
        onMoved();
      } finally {
        setBusy(false);
      }
    },
    [busy, moveTask, onMoved, task.id, t],
  );

  // 没有任何合法流转（已取消是终态）—— 不画一个点不动的控件。
  if (options.length === 0) return null;

  return (
    <Dropdown
      // 与它同一行的 类型 / 优先级 是 standard 变体：同一个字段行里控件必须同高
      // 同宽，否则"状态"会读成一行里塞进来的小控件。
      size="standard"
      value={picked}
      onChange={(v) => void handle(v)}
      options={options}
      // 占位项显示当前状态：控件自己就是"这条任务现在在哪一列"。
      placeholder={{ value: "", label: t(STATUS_I18N[task.status]), selectable: true }}
      disabled={busy}
      // 可见标签由外层 Field 提供（「状态」），所以不再挂 aria-label ——
      // 无障碍名必须包含可见标签，否则读屏听到的是「移动到」而眼前写的是「状态」。
      title={t("pm.task.moveTo")}
    />
  );
}
