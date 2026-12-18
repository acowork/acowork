/**
 * LibraryIconGrid — the Builtin page of `LIBRARY_ICONS`: 5 columns × 6 rows
 * (`LIBRARY_ICON_PAGE_SIZE`) with a page strip underneath.
 *
 * Shared by the doc-library picker and the PM project/workflow picker — they
 * render the same catalogue, so they must page it the same way.
 *
 * Opens on the page holding the current selection (the component mounts when
 * the popup opens, so the initial state is re-evaluated per open).
 */

import { useState } from "react";
import { Check } from "lucide-react";
import {
  LIBRARY_ICON_IDS,
  LIBRARY_ICON_PAGES,
  LIBRARY_ICON_PAGE_SIZE,
} from "../../lib/libraryIcons";
import { LibraryIcon } from "./LibraryIcon";
import { cn } from "../../lib/utils";

export function LibraryIconGrid({
  selectedId,
  onPick,
  disabled,
}: {
  selectedId?: string | null;
  onPick: (id: string) => void;
  disabled?: boolean;
}) {
  const [page, setPage] = useState(() => {
    const index = selectedId ? LIBRARY_ICON_IDS.indexOf(selectedId) : -1;
    return index < 0 ? 0 : Math.floor(index / LIBRARY_ICON_PAGE_SIZE);
  });
  const start = page * LIBRARY_ICON_PAGE_SIZE;
  const ids = LIBRARY_ICON_IDS.slice(start, start + LIBRARY_ICON_PAGE_SIZE);

  return (
    <div>
      <div className="grid grid-cols-5 gap-1.5">
        {ids.map((id) => {
          const selected = selectedId === id;
          return (
            <button
              key={id}
              type="button"
              disabled={disabled}
              onClick={() => onPick(id)}
              aria-label={id}
              aria-pressed={selected}
              title={id}
              className={cn(
                "relative flex aspect-square items-center justify-center rounded-md p-1 transition-colors",
                selected
                  ? "bg-accent/15 ring-1 ring-accent"
                  : "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
              )}
            >
              <LibraryIcon icon={id} size={20} />
              {selected && (
                <Check className="absolute -right-0.5 -top-0.5 h-3 w-3 rounded-full bg-btn-solid p-[1px] text-white" />
              )}
            </button>
          );
        })}
      </div>

      {/* Numerical labels — language-neutral, so no i18n keys. */}
      <nav className="mt-2 flex items-center justify-center gap-1">
        {Array.from({ length: LIBRARY_ICON_PAGES }, (_, i) => (
          <button
            key={i}
            type="button"
            onClick={() => setPage(i)}
            aria-label={String(i + 1)}
            aria-current={page === i ? "page" : undefined}
            className={cn(
              "h-5 min-w-5 rounded px-1 text-[11px] leading-5 transition-colors",
              page === i
                ? "bg-accent/15 text-text"
                : "text-text-tertiary hover:bg-[var(--color-accent)]/10",
            )}
          >
            {i + 1}
          </button>
        ))}
      </nav>
    </div>
  );
}
