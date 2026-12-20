/**
 * SidebarEntityRow — the two-line "entity" row every sidebar list uses.
 *
 * Reference implementation is the bots list: avatar left, name over meta
 * right (`sidebarRowCn` in `lib/ui-styles.ts` owns every number). The PM
 * project list and the doc library rows are the same kind of thing, so they
 * render through this component rather than re-deriving the geometry — that
 * is what keeps the three capsules reading as one list language.
 *
 * Two shapes, because the container differs but the identity does not:
 *
 * - default — the whole row is the click target (`<button>`), which is what
 *   pm's project rows are;
 * - `actions` present — the identity is an inner `<button>` and the tail
 *   controls (rename / delete / new-doc icon buttons) live OUTSIDE it, since
 *   a button cannot contain buttons. Doc's library rows are this shape.
 *
 * The component is presentational on purpose: no store, no i18n, no business
 * rules. Selection is a boolean, not an id — the caller decides what "here"
 * means (a project id, a dir id, an instance id).
 */

import type { MouseEvent, ReactNode } from "react";
import { cn } from "../../lib/utils";
import { TreeGuideBranch } from "./treeGuide";
import {
  SIDEBAR_ROW_META_MIN_HEIGHT,
  listRowHover,
  sidebarRowCn,
  sidebarRowMetaCn,
  sidebarRowSelectedCn,
  sidebarRowTitleCn,
} from "../../lib/ui-styles";

export interface SidebarEntityRowProps {
  /** Left slot — an `AVATAR_CSS` avatar or an icon tile of the same edge. */
  avatar: ReactNode;
  /** Line 1 — the entity's name. */
  title: ReactNode;
  /**
   * Line 2 — the row's meta. Empty / undefined leaves the line blank; the
   * row keeps its height either way (`SIDEBAR_ROW_META_MIN_HEIGHT`).
   */
  meta?: ReactNode;
  /** Line-1 right slot — counts, presence dot, status. */
  trailing?: ReactNode;
  /**
   * Row-tail controls (icon buttons). Their presence switches the row to the
   * inner-button shape; they are the caller's `group-hover` responsibility,
   * so the row only provides the `group` hook.
   */
  actions?: ReactNode;
  /**
   * Always-visible tail, rendered AFTER `actions` and flush to the row's right
   * edge: a state indicator (the doc library's expand chevron, its child
   * count) that must never move.
   *
   * Order is the whole point. An indicator parked in `trailing` sits to the
   * LEFT of the hover-revealed controls, so it slides left every time they
   * appear — the jump this replaces. In `tail` it is the last element of the
   * row, so revealing controls to its left cannot shift it, and both slots are
   * children of the same centered flex row, so the indicator and the controls
   * share one vertical centre line.
   */
  tail?: ReactNode;
  selected?: boolean;
  onClick?: () => void;
  onDoubleClick?: () => void;
  onContextMenu?: (e: MouseEvent) => void;
  /** Native tooltip — for information too long for line 2. */
  titleAttr?: string;
  /** `aria-current` for the selected row (list selectors). */
  ariaCurrent?: "page" | undefined;
  /** `aria-expanded` for containers that expand a tree underneath. */
  ariaExpanded?: boolean;
  ariaLabel?: string;
  /** Extra classes on the row itself (indentation, `group`, …). */
  className?: string;
  /**
   * Tree guide: the elbow from the parent's rail into this row's leading mark.
   * Both numbers are px counted from the row's own left edge, so a row that
   * starts inside a `pl-3` nest passes `from: rail - 12`. See `treeGuide.tsx`.
   */
  guide?: { from: number; to: number };
  /** Extra classes on the name — status colours the caller owns. */
  titleClassName?: string;
  /** Passed to the row element for tests. */
  testId?: string;
}

export function SidebarEntityRow({
  avatar,
  title,
  meta,
  trailing,
  actions,
  tail,
  selected = false,
  onClick,
  onDoubleClick,
  onContextMenu,
  titleAttr,
  ariaCurrent,
  ariaExpanded,
  ariaLabel,
  className,
  guide,
  titleClassName,
  testId,
}: SidebarEntityRowProps) {
  const interactive = !!onClick;
  const rowClass = cn(
    "group",
    sidebarRowCn,
    interactive && "cursor-pointer text-left",
    selected ? sidebarRowSelectedCn : cn("text-text-secondary", listRowHover),
    className,
  );

  // A row with nothing in its tail is one button: simplest and most
  // accessible shape, and it keeps `aria-current` on the element clicked.
  if (!actions && !tail) {
    return (
      <button
        type="button"
        onClick={onClick}
        onDoubleClick={onDoubleClick}
        onContextMenu={onContextMenu}
        title={titleAttr}
        aria-current={ariaCurrent}
        aria-expanded={ariaExpanded}
        aria-label={ariaLabel}
        data-testid={testId}
        className={cn("w-full", rowClass)}
      >
        {guide && <TreeGuideBranch from={guide.from} to={guide.to} />}
        {identity(avatar, title, meta, trailing, titleClassName)}
      </button>
    );
  }

  // With tail controls the row is a plain container: the identity button
  // fills the width, the controls sit after it. `group` is on the row so the
  // caller's `group-hover:flex` reveal covers the identity too.
  return (
    <div
      title={titleAttr}
      data-testid={testId}
      className={rowClass}
    >
      {guide && <TreeGuideBranch from={guide.from} to={guide.to} />}
      <button
        type="button"
        onClick={onClick}
        onDoubleClick={onDoubleClick}
        onContextMenu={onContextMenu}
        aria-current={ariaCurrent}
        aria-expanded={ariaExpanded}
        aria-label={ariaLabel}
        className="flex min-w-0 flex-1 items-center gap-3 text-left focus:outline-none focus-visible:ring-1 focus-visible:ring-current rounded-md"
      >
        {identity(avatar, title, meta, trailing, titleClassName)}
      </button>
      {/* One right cluster, zero internal gap. Two sibling slots would each
          take the row's `gap-3`, and a 12px hole opened between the `⋯` and
          the indicator it belongs next to. Inside the cluster the indicator
          comes LAST: revealing controls to its left cannot move it. */}
      {(actions || tail) && (
        <span className="flex shrink-0 items-center">
          {actions && (
            <span className="hidden items-center group-hover:flex group-focus-within:flex has-[.row-menu-open]:flex">
              {actions}
            </span>
          )}
          {tail}
        </span>
      )}
    </div>
  );
}

/** The identity block — identical in both shapes, so the geometry is written once. */
function identity(
  avatar: ReactNode,
  title: ReactNode,
  meta: ReactNode,
  trailing: ReactNode,
  titleClassName?: string,
) {
  return (
    <>
      <span className="shrink-0">{avatar}</span>
      <div className="min-w-0 flex-1 overflow-hidden">
        <div className="flex items-center justify-between gap-2">
          <div
            className={cn(
              sidebarRowTitleCn,
              "min-w-0",
              // The selection wash is a soft theme-tinted fill, so the
              // foreground keeps the normal text token — a white title on
              // light-mode gray was unreadable (it survived from the old
              // solid-accent fill).
              "text-text",
              titleClassName,
            )}
          >
            {title}
          </div>
          {trailing}
        </div>
        <div
          className="mt-0.5 flex items-center"
          style={{ minHeight: SIDEBAR_ROW_META_MIN_HEIGHT }}
        >
          {meta === null || meta === undefined || meta === "" ? (
            // Height placeholder only — an empty meta line must not shorten
            // the row (and must not be announced by a screen reader).
            <span aria-hidden />
          ) : (
            <span
              className={cn(
                sidebarRowMetaCn,
                "text-text-tertiary",
              )}
            >
              {meta}
            </span>
          )}
        </div>
      </div>
    </>
  );
}