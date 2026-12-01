/**
 * WorkflowView — main pane for a selected workflow (design 36 §7).
 *
 * Edit mode hosts WorkflowCanvas (shared templates + instance graph).
 * Run mode stays a placeholder until M3.
 */

import { useState } from "react";
import { Settings2 } from "lucide-react";
import { cn } from "../../lib/utils";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { ProjectAvatar } from "../../components/common/ProjectAvatar";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { WorkflowCanvas } from "./workflow/WorkflowCanvas";
import { WorkflowRunView } from "./workflow/WorkflowRunView";

type Mode = "edit" | "run";

export function WorkflowView() {
  const selected = usePmWorkflowStore((s) => s.selected);
  const setPmPanelOpen = useLayoutStore((s) => s.setPmPanelOpen);
  const [mode, setMode] = useState<Mode>("edit");

  if (!selected) {
    return (
      <main
        className={cn(
          CAPSULE_PANE_CN,
          "flex min-w-0 flex-1 items-center justify-center bg-page-bg",
        )}
      >
        <div className="flex flex-col items-center gap-3 p-8 text-text-tertiary">
          <div className="text-3xl opacity-40">🔀</div>
          <p className="text-sm">选择或新建一个工作流</p>
        </div>
      </main>
    );
  }

  const nodeCount = selected.definition?.nodes?.length ?? 0;
  const edgeCount = selected.definition?.edges?.length ?? 0;
  const period = selected.schedule?.period;

  return (
    <main className={cn(CAPSULE_PANE_CN, "flex min-w-0 flex-1 flex-col bg-page-bg")}>
      <header className="flex shrink-0 items-center gap-3 border-b border-border-divider px-4 py-2.5">
        <ProjectAvatar project={selected} scope="workflow" size={26} />
        <div className="min-w-0 flex-1">
          <h1 className="truncate text-sm font-semibold text-text-primary">
            {selected.title}
          </h1>
          <p className="truncate text-[11px] text-text-tertiary">
            {selected.description ||
              `${period ? period : "未设周期"} · ${nodeCount} 个节点 · ${edgeCount} 条边`}
          </p>
        </div>
        <div
          className="control-surface flex rounded-lg border border-border-divider bg-surface p-0.5"
          role="tablist"
          aria-label="编辑或运行"
        >
          <button
            type="button"
            role="tab"
            aria-selected={mode === "edit"}
            className={cn(
              "h-7 rounded-md px-3 text-xs",
              mode === "edit"
                ? "bg-page-bg font-medium text-text-primary"
                : "text-text-tertiary",
            )}
            onClick={() => setMode("edit")}
          >
            编辑
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={mode === "run"}
            className={cn(
              "h-7 rounded-md px-3 text-xs",
              mode === "run"
                ? "bg-page-bg font-medium text-text-primary"
                : "text-text-tertiary",
            )}
            onClick={() => setMode("run")}
          >
            运行
          </button>
        </div>
        <button
          type="button"
          className="flex h-7 items-center gap-1 rounded-md border border-border-divider px-2 text-xs text-text-secondary hover:bg-surface"
          title="设置"
          onClick={() => setPmPanelOpen(true)}
        >
          <Settings2 className="h-3.5 w-3.5" />
          设置
        </button>
      </header>

      <div className="relative min-h-0 flex-1 overflow-hidden">
        {mode === "edit" ? (
          <WorkflowCanvas workflow={selected} />
        ) : (
          <WorkflowRunView workflow={selected} />
        )}
      </div>
    </main>
  );
}
