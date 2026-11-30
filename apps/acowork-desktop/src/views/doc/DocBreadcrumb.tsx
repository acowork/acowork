/**
 * DocBreadcrumb — center-pane trail: All libraries → library → folders → document.
 *
 * Clicks walk up via `docNav` (dirty editors get the discard confirm).
 * The current crumb is plain text; ancestors are buttons.
 */

import { ChevronRight } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { enterFolder, enterLibrary, goDocHome, type DirCrumb } from "./docNav";

export interface DocBreadcrumbProps {
  /** Path from library (first) down to the current folder (last), exclusive of the open doc. */
  path?: DirCrumb[];
  docName?: string | null;
  className?: string;
}

export function DocBreadcrumb({ path = [], docName, className }: DocBreadcrumbProps) {
  const { t } = useTranslation();
  const atHome = path.length === 0 && !docName;

  return (
    <nav
      aria-label={t("doc.nav.breadcrumb")}
      className={cn("flex min-w-0 items-center gap-1 text-xs", className)}
    >
      {atHome ? (
        <span className="truncate font-medium text-text-secondary">
          {t("doc.library.allLibraries")}
        </span>
      ) : (
        <button
          type="button"
          onClick={() => goDocHome()}
          className="shrink-0 truncate text-text-tertiary transition-colors hover:text-text-secondary"
        >
          {t("doc.library.allLibraries")}
        </button>
      )}

      {path.map((crumb, index) => {
        const isLast = index === path.length - 1 && !docName;
        const isLibrary = index === 0;
        return (
          <span key={crumb.id} className="flex min-w-0 items-center gap-1">
            <ChevronRight className="h-3 w-3 shrink-0 text-text-tertiary" aria-hidden />
            {isLast ? (
              <span className="min-w-0 truncate font-medium text-text-secondary">{crumb.name}</span>
            ) : (
              <button
                type="button"
                onClick={() =>
                  isLibrary
                    ? enterLibrary(crumb.id, crumb.name)
                    : enterFolder(crumb.id, crumb.name)
                }
                className="min-w-0 truncate text-text-tertiary transition-colors hover:text-text-secondary"
              >
                {crumb.name}
              </button>
            )}
          </span>
        );
      })}

      {docName && (
        <>
          <ChevronRight className="h-3 w-3 shrink-0 text-text-tertiary" aria-hidden />
          <span className="min-w-0 truncate font-medium text-text-secondary">{docName}</span>
        </>
      )}
    </nav>
  );
}
