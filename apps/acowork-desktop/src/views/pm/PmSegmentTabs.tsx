/**
 * PmSegmentTabs — 项目 / 工作流分段，嵌在左侧列表胶囊内（搜索框下方、列表上方）。
 *
 * 不要做成整页顶栏：那会拆开「左侧列表胶囊 + 右侧内容」的既有布局语法。
 * 切换只换列表数据源与右侧面板，外壳几何不变。
 */

import { cn } from "../../lib/utils";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";

export function PmSegmentTabs() {
  const segment = usePmWorkflowStore((s) => s.segment);
  const setSegment = usePmWorkflowStore((s) => s.setSegment);

  return (
    <div
      className="flex shrink-0 items-center gap-1 border-b border-border-divider px-2 py-1.5"
      role="tablist"
      aria-label="项目或工作流"
    >
      <button
        type="button"
        role="tab"
        aria-selected={segment === "projects"}
        className={cn(
          "min-w-0 flex-1 rounded-md px-2 py-1 text-xs",
          segment === "projects"
            ? "bg-surface font-medium text-text-primary"
            : "text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary",
        )}
        onClick={() => setSegment("projects")}
      >
        项目
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={segment === "workflows"}
        className={cn(
          "min-w-0 flex-1 rounded-md px-2 py-1 text-xs",
          segment === "workflows"
            ? "bg-surface font-medium text-text-primary"
            : "text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary",
        )}
        onClick={() => setSegment("workflows")}
      >
        工作流
      </button>
    </div>
  );
}
