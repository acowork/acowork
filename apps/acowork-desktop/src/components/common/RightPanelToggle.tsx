/**
 * Right-panel toggle — VS Code's "layout panel" glyph: one outer frame with
 * a tall pane on the right.
 *
 * State is carried by the small pane's *fill*, not an arrow:
 *   - open   → pane filled with the global accent colour, frame stroked
 *   - closed → pane hollow (frame colour), only the outer frame stroked
 * The glyph is drawn in both states rather than swapped between two icons so
 * the frame stays pixel-identical and the button never "jumps" on toggle.
 *
 * It used to live in the title bar's right cluster. It now sits in the chat
 * tab strip, right of the 🕐 history button: the panel it collapses is the
 * chat surface's own right rail, so the control belongs next to the tabs it
 * affects rather than in window chrome far from it.
 */
import { useLayoutStore } from "../../stores/layoutStore";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { Tooltip } from "./Tooltip";

export function RightPanelIcon({ className, open }: { className?: string; open: boolean }) {
  return (
    <svg
      className={className}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {/* Outer frame */}
      <rect x="2.75" y="4" width="18.5" height="16" rx="2.5" />
      {/* Right pane — the only part that changes between states */}
      {open ? (
        <rect x="14.5" y="4" width="6.75" height="16" rx="2.5" fill="var(--color-accent)" stroke="var(--color-accent)" />
      ) : (
        <rect x="14.5" y="4" width="6.75" height="16" rx="2.5" />
      )}
      {/* Divider between main area and pane */}
      <path d="M14.5 4v16" />
    </svg>
  );
}

/** The toggle itself: reads/writes `layoutStore.rightPanelCollapsed`, so it
 *  follows a collapse started anywhere else (RightNavBar, the panel itself). */
export function RightPanelToggle({ className }: { className?: string }) {
  const { t } = useTranslation();
  const rightPanelCollapsed = useLayoutStore((s) => s.rightPanelCollapsed);
  const setRightPanelCollapsed = useLayoutStore((s) => s.setRightPanelCollapsed);
  const label = rightPanelCollapsed
    ? t("titleBar.expandRightPanel")
    : t("titleBar.collapseRightPanel");

  return (
    <div className="relative inline-flex">
      <Tooltip content={label} variant="plain">
        <button
          type="button"
          onClick={() => setRightPanelCollapsed((prev) => !prev)}
          aria-pressed={!rightPanelCollapsed}
          aria-label={label}
          className={cn(
            "inline-flex h-6 w-6 items-center justify-center rounded text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
            className,
          )}
        >
          <RightPanelIcon className="h-3.5 w-3.5" open={!rightPanelCollapsed} />
        </button>
      </Tooltip>
    </div>
  );
}