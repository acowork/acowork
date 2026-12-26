/**
 * ProjectsHome — Projects L1 middle-pane home (LibraryLanding grammar).
 *
 * Card grid of projects + "New project" CTA. Selection stays null until a
 * card / tree leaf is clicked; create opens the dialog hosted by ProjectsView.
 */

import { Plus } from "lucide-react";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { DefaultIcon, ProjectAvatar } from "../../components/common/ProjectAvatar";
import { useTranslation } from "../../i18n/useTranslation";
import { cardSurface, docTopBarAction, docTopBarRow } from "../../lib/ui-styles";
import { cn } from "../../lib/utils";
import { usePmProjectStore } from "../../stores/pm/projectStore";

export function ProjectsHome() {
  const { t } = useTranslation();
  const projects = usePmProjectStore((s) => s.projects);
  const counts = usePmProjectStore((s) => s.counts);
  const selectProject = usePmProjectStore((s) => s.selectProject);
  const openCreate = usePmProjectStore((s) => s.openCreate);

  return (
    <main
      className={cn(CAPSULE_PANE_CN, "flex min-w-0 flex-1 flex-col overflow-hidden bg-page-bg")}
      data-testid="projects-home"
    >
      <div className={docTopBarRow}>
        <span className="flex min-w-0 items-center gap-2 text-xs font-medium text-text-secondary">
          <span className="truncate">{t("pm.projectsHomeTitle")}</span>
          {projects.length > 0 ? (
            <span className="shrink-0 text-text-tertiary">· {projects.length}</span>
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
          {t("pm.newProject")}
        </button>
      </div>

      <OverlayScrollbar fill="flex" className="p-4">
        {projects.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 text-text-tertiary">
            <DefaultIcon scope="project" size={40} className="opacity-60" />
            <p className="text-xs">{t("pm.emptyTitle")}</p>
            <p className="max-w-sm text-center text-11">{t("pm.emptyDesc")}</p>
            <button
              type="button"
              onClick={() => openCreate()}
              className="mt-1 rounded-full bg-btn-solid px-3.5 py-1.5 text-xs font-medium text-white hover:bg-btn-solid-hover"
            >
              {t("pm.newProject")}
            </button>
          </div>
        ) : (
          <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3">
            {projects.map((p) => {
              const c = counts[p.id];
              return (
                <button
                  key={p.id}
                  type="button"
                  onClick={() => selectProject(p.id)}
                  data-testid={`projects-home-card-${p.id}`}
                  className={cn(
                  cardSurface,
                  "list-row group flex min-h-[104px] flex-col gap-2 p-3.5 text-left transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                )}
                >
                  <span className="flex items-center gap-2">
                    <ProjectAvatar project={p} size={28} />
                    <span className="min-w-0 flex-1 truncate text-xs font-medium text-text-primary">
                      {p.title}
                    </span>
                  </span>
                  <span className="line-clamp-2 min-h-[2.4em] text-11 text-text-tertiary">
                    {p.description || t("pm.noDescription")}
                  </span>
                  <span className="mt-auto flex items-center justify-between gap-2 text-10 text-text-tertiary">
                    <span className="truncate">
                      {c ? `${t("pm.statTotal")}: ${c.total}` : "\u00a0"}
                    </span>
                    {c && c.submitted > 0 ? (
                      <span className="shrink-0 text-warning-quiet">
                        {c.submitted}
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
