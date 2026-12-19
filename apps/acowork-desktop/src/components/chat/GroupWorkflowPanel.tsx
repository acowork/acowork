/**
 * GroupWorkflowPanel — 工作流群聊右侧槽位里的 Workflows 面板。
 *
 * 工作流群背后的容器 id 是 `w-…`（见 `splitGroupsByKind`），也就是工作流本体，
 * 所以这个群的右侧要看的是这个工作流**正在执行的那一轮**：`status === "running"`
 * 的运行里，每个节点任务一行（节点名 + 状态），点一行弹出它的任务弹框（与看板
 * 卡片同一个 `TaskEditDialog`）。没在跑就显示空态 —— 历史轮次留在 PM 的工作流
 * 运行视图里，不属于「此刻正在发生什么」。
 *
 * 轮询 3s（和工作流运行视图同一个节奏）：运行中的一轮节点会开始、会交活，而面板
 * 打开期间也可能新起一轮。写法照 `WorkflowRunView`：相同内容不产生新对象，
 * 否则三秒一次的空转就是整片面板重渲染（AGENTS.md，「Identity-preserving」）。
 */

import { useEffect, useState } from "react";
import { paneGutterClass, paneResizeHandleClass, paneResizeHitClass } from "../layout/layoutGeometry";
import { cn } from "../../lib/utils";
import { log } from "../../lib/logger";
import { mergeIfChanged } from "../../lib/identityPatch";
import * as pmApi from "../../lib/pm-api";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { useTranslation } from "../../i18n/useTranslation";
import { useActiveGroupProjectId, isWorkflowGroupId } from "../../stores/projectGroupStore";
import { usePmTaskDetailStore } from "../../stores/pm/taskDetailStore";
import { runTaskChip } from "../../views/pm/workflow/WorkflowRunView";
import { TaskEditDialog } from "../../views/pm/TaskEditDialog";
import type { PmWorkflowInstanceNode, PmWorkflowRunDetail } from "../../lib/pm-types";

const POLL_MS = 3000;

interface GroupWorkflowPanelProps {
  width: number;
  onResizeStart?: (e: React.MouseEvent) => void;
  /** Rendered inside the hover drawer: the drawer owns the geometry. */
  overlay?: boolean;
}

export function GroupWorkflowPanel({ width, onResizeStart, overlay = false }: GroupWorkflowPanelProps) {
  const { t } = useTranslation();
  const containerId = useActiveGroupProjectId();
  const workflowId = isWorkflowGroupId(containerId) ? containerId : undefined;

  const [detail, setDetail] = useState<PmWorkflowRunDetail | null>(null);
  const [loaded, setLoaded] = useState(false);
  const openTask = usePmTaskDetailStore((s) => s.openTask);
  const dialogOpen = usePmTaskDetailStore((s) => s.frames.length > 0);
  const clearDetail = usePmTaskDetailStore((s) => s.clear);

  useEffect(() => {
    if (!workflowId) {
      setDetail(null);
      setLoaded(true);
      return;
    }
    let cancelled = false;
    const load = async () => {
      try {
        const runs = await pmApi.listWorkflowRuns(workflowId);
        const live = runs.find((r) => r.status === "running");
        const d = live ? await pmApi.getWorkflowRun(workflowId, live.id) : null;
        if (cancelled) return;
        setDetail((prev) =>
          d === null ? null : prev && prev.id === d.id ? mergeIfChanged(prev, d) : d,
        );
      } catch (e) {
        log.warn("[pm:workflow] group panel: load running run failed:", e);
      } finally {
        if (!cancelled) setLoaded(true);
      }
    };
    void load();
    const timer = setInterval(() => void load(), POLL_MS);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [workflowId]);

  const tasks = detail?.tasks ?? [];
  // 自动审批节点交活后状态停在 `submitted`，那不是「待审」—— `runTaskChip`
  // 靠节点定义里的 `approval` 分辨这两种 submitted。
  const approvalByNode = new Map<PmWorkflowInstanceNode["id"], PmWorkflowInstanceNode["approval"]>();
  for (const n of detail?.definition_snapshot?.nodes ?? []) approvalByNode.set(n.id, n.approval);

  return (
    <div
      className={cn("relative flex shrink-0 flex-col", overlay ? "h-full w-full" : paneGutterClass)}
      style={overlay ? undefined : { width }}
    >
      {!overlay && onResizeStart && (
        <div className={paneResizeHandleClass} onMouseDown={onResizeStart}>
          <div className={paneResizeHitClass} />
        </div>
      )}

      <div className={cn(CAPSULE_PANE_CN, "flex-1 bg-right-panel")}>
        {/* 面板头去掉了：这一页是 `GroupRightPanel` 里的 Workflows tab，
            顶上的胶囊已经写着它的名字。 */}
        {loaded && tasks.length === 0 ? (
          <div className="px-3 py-2 text-xs text-text-tertiary">
            {t("pm.workflowGroupNoRun")}
          </div>
        ) : (
          <OverlayScrollbar fill="flex" className="p-2">
            <div className="flex flex-col gap-1.5">
              {tasks.map((task) => {
                const chip = runTaskChip(task.status, approvalByNode.get(task.node_id));
                return (
                  <button
                    key={task.task_id}
                    type="button"
                    onClick={() => void openTask(task.task_id)}
                    // In capsule mode this row IS a capsule (it is a `button`),
                    // so the padding has to clear the end caps: 16px ≈ the
                    // corner radius of a 32px row, or the title starts inside
                    // the arc.
                    className="flex w-full items-center gap-2 rounded-[14px] bg-black/[0.04] px-4 py-2 text-left transition-colors hover:bg-black/[0.08] dark:bg-white/[0.07] dark:hover:bg-white/[0.12]"
                  >
                    <span className="min-w-0 flex-1 truncate text-xs font-medium text-text-primary">
                      {task.title}
                    </span>
                    <span
                      className={cn(
                        "shrink-0 rounded-full px-2 py-0.5 text-10 font-medium",
                        chip.className,
                      )}
                    >
                      {chip.label}
                    </span>
                  </button>
                );
              })}
            </div>
          </OverlayScrollbar>
        )}

        {/* 节点任务的弹框：和看板卡片同一个面（`TasksColumnFlow` 也是这么挂的） */}
        {dialogOpen && <TaskEditDialog onClose={clearDetail} />}
      </div>
    </div>
  );
}
