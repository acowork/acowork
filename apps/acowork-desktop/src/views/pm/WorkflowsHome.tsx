/**
 * WorkflowsHome — Workflows L1 middle-pane home (LibraryLanding grammar).
 *
 * Card grid of workflows + "New workflow" CTA. Selection stays null until a
 * card / tree leaf is clicked; create opens the dialog hosted by ProjectsView.
 */

import { Plus } from "lucide-react";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { DefaultIcon, ProjectAvatar } from "../../components/common/ProjectAvatar";
import { useTranslation } from "../../i18n/useTranslation";
import { cardSurface, docTopBarAction, docTopBarRow } from "../../lib/ui-styles";
import { cn } from "../../lib/utils";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";

function workflowStatusLabel(t: (key: string) => string, status: string): string {
  const key = `pm.workflowStatus_${status}`;
  const label = t(key);
  return label === key ? status : label;
}

export function WorkflowsHome() {
  const { t } = useTranslation();
  const workflows = usePmWorkflowStore((s) => s.workflows);
  const counts = usePmWorkflowStore((s) => s.counts);
  const selectWorkflow = usePmWorkflowStore((s) => s.selectWorkflow);
  const openCreate = usePmWorkflowStore((s) => s.openCreate);

  return (
    <main
      className={cn(CAPSULE_PANE_CN, "flex min-w-0 flex-1 flex-col overflow-hidden bg-page-bg")}
      data-testid="workflows-home"
    >
      <div className={docTopBarRow}>
        <span className="flex min-w-0 items-center gap-2 text-xs font-medium text-text-secondary">
          <span className="truncate">{t("pm.workflowsHomeTitle")}</span>
          {workflows.length > 0 ? (
            <span className="shrink-0 text-text-tertiary">· {workflows.length}</span>
          ) : null}
        </span>
        <button
          type="button"
          onClick={() => openCreate()}
          className={cn(
            docTopBarAction,
            "rounded-full font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
          )}
        >
          <Plus className="h-3.5 w-3.5" aria-hidden />
          {t("pm.newWorkflow")}
        </button>
      </div>

      <OverlayScrollbar fill="flex" className="p-4">
        {workflows.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 text-text-tertiary">
            <DefaultIcon scope="workflow" size={40} className="opacity-60" />
            <p className="text-xs">{t("pm.workflowsEmptyTitle")}</p>
            <p className="max-w-sm text-center text-11">{t("pm.workflowsEmptyDesc")}</p>
            <button
              type="button"
              onClick={() => openCreate()}
              className="mt-1 rounded-full bg-btn-solid px-3.5 py-1.5 text-xs font-medium text-white hover:bg-btn-solid-hover"
            >
              {t("pm.newWorkflow")}
            </button>
          </div>
        ) : (
          <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3">
            {workflows.map((w) => {
              const c = counts[w.id];
              return (
                <button
                  key={w.id}
                  type="button"
                  onClick={() => selectWorkflow(w.id)}
                  data-testid={`workflows-home-card-${w.id}`}
                  className={cn(
                  cardSurface,
                  "list-row group flex min-h-[104px] flex-col gap-2 p-3.5 text-left transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                )}
                >
                  <span className="flex items-center gap-2">
                    <ProjectAvatar project={w} scope="workflow" size={28} />
                    <span className="min-w-0 flex-1 truncate text-xs font-medium text-text-primary">
                      {w.title}
                    </span>
                  </span>
                  <span className="line-clamp-2 min-h-[2.4em] text-11 text-text-tertiary">
                    {w.description || t("pm.noDescription")}
                  </span>
                  <span className="mt-auto flex items-center justify-between gap-2 text-10 text-text-tertiary">
                    <span className="truncate">
                      {workflowStatusLabel(t, w.status)}
                    </span>
                    {c && c.total > 0 ? (
                      <span className="shrink-0 tabular-nums">
                        {t("pm.statTotal")}: {c.total}
                      </span>
                    ) : null}
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </OverlayScrollbar>
    </main>
  );
}
