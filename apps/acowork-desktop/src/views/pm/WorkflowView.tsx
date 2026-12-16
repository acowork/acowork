/**
 * WorkflowView — main pane for a selected workflow (design 36 §7).
 *
 * Edit mode hosts WorkflowCanvas (shared templates + instance graph).
 * Run mode stays a placeholder until M3.
 */

import { useEffect } from "react";
import { cn } from "../../lib/utils";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { ProjectAvatar } from "../../components/common/ProjectAvatar";
import { CapsuleSegmented } from "../../components/common/CapsuleSegmented";
import { Tooltip } from "../../components/common/Tooltip";
import {
  FilledSettingsIcon,
  OutlineSettingsIcon,
} from "../../components/common/SettingsIcon";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { useTranslation } from "../../i18n/useTranslation";
import { WorkflowCanvas } from "./workflow/WorkflowCanvas";
import { WorkflowRunView } from "./workflow/WorkflowRunView";

export function WorkflowView() {
  const { t } = useTranslation();
  const selected = usePmWorkflowStore((s) => s.selected);
  const selectWorkflow = usePmWorkflowStore((s) => s.selectWorkflow);
  const mode = usePmWorkflowStore((s) => s.detailMode);
  const setDetailMode = usePmWorkflowStore((s) => s.setDetailMode);
  const pmPanelOpen = useLayoutStore((s) => s.pmPanelOpen);
  const setPmPanelOpen = useLayoutStore((s) => s.setPmPanelOpen);

  // Re-enter / remount must re-pull definition: switching panes keeps
  // `selected` in the store, so selectWorkflow is not called again.
  useEffect(() => {
    if (!selected?.id) return;
    selectWorkflow(selected.id);
    // Only on id change / mount — not on every definition patch from the refresh itself.
    // eslint-disable-next-line react-hooks/exhaustive-deps -- intentional: id only
  }, [selected?.id, selectWorkflow]);

  // Null selection is routed to WorkflowsHome by ProjectsView; keep a
  // defensive guard so this detail pane never paints an orphan placeholder.
  if (!selected) return null;

  const nodeCount = selected.definition?.nodes?.length ?? 0;
  const edgeCount = selected.definition?.edges?.length ?? 0;
  const period = selected.schedule?.period;

  return (
    <main className={cn(CAPSULE_PANE_CN, "flex min-w-0 flex-1 flex-col bg-page-bg")}>
      <header className="flex shrink-0 items-center gap-3 border-b border-black/[0.04] px-4 py-2.5 dark:border-white/[0.06]">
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
        <CapsuleSegmented
          items={[
            { key: "edit" as const, label: t("pm.workflowModeEdit") },
            { key: "run" as const, label: t("pm.workflowModeRun") },
          ]}
          value={mode}
          onChange={setDetailMode}
          ariaLabel={t("pm.workflowModeLabel")}
          semantics="tab"
          size="md"
        />
        <Tooltip
          content={
            pmPanelOpen
              ? t("titleBar.collapseRightPanel")
              : t("pm.settingsPanel.workflowTitle")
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
                : t("pm.settingsPanel.workflowTitle")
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
