/**
 * treeGuide.tsx — the ONE tree guide-line vocabulary.
 *
 * Indent alone did not read as hierarchy: a doc tree three levels deep was a
 * wall of slightly-shifted rows, and the only structure cue was "this row
 * starts a few pixels further right". The reference designs solve it with a
 * faint rail plus a short elbow into each child — the relationship is drawn,
 * not inferred.
 *
 * Two pieces, because the two jobs live at different levels of the DOM:
 *
 *   - `<TreeGuideGroup railX>` wraps the *block* of children and paints the
 *     vertical rail once for the whole block. The rail is absolutely
 *     positioned, so it takes part in no layout: the rows' own indent
 *     (`rowIndent`, `TREE_NEST_CN`) is untouched and names do not lose width.
 *   - `<TreeGuideBranch from to>` is painted *inside a row* — a quarter-round
 *     elbow from the rail to that row's leading glyph. It needs the row to be
 *     the positioned ancestor, hence `TREE_GUIDE_ROW_CN` on the row.
 *
 * Coordinates are px inside the row / group box, counted from its left edge.
 * That is deliberate: every row of a tree shares one left edge (indent is
 * padding, not nesting), so a single number per level is enough and callers
 * can hand it in without measuring anything.
 *
 * Contrast is intentionally low — `--color-border-divider` is the app's
 * weakest hairline (lighter than `border-strong`, which the library rail used
 * and which read as structure chrome rather than a whisper). A guide line
 * that competes with the text it explains is the failure this avoids.
 */
import type { ReactNode } from "react";
import { cn } from "../../lib/utils";

/** The rail / elbow colour — the weakest hairline token in the theme. */
export const TREE_GUIDE_LINE_CN = "bg-[var(--color-border-divider)]";

/** A row that paints a branch must be the positioned ancestor of that branch. */
export const TREE_GUIDE_ROW_CN = "relative";

/* ── The left sidebar (AgentList / UserList) ───────────────────────────────
 *
 * The doc tree above is FLAT: every row shares one left edge and the indent is
 * row padding, so a rail is one number per depth. The left tree is the other
 * shape — each level is wrapped in a `pl-3` nest box, so a row's left edge
 * moves with its depth. Coordinates measured from the nest box are therefore
 * depth-independent: the same numbers work at every level.
 *
 * **The rail runs down the parent's own glyph edge** — that is what makes the
 * line read as "these rows come out of THAT row". A rail parked in the gutter
 * (the first cut) floats left of everything and connects to nothing: the eye
 * has to travel ~20px of empty space to find the parent, and the line looks
 * like a stray border. So the x is derived, not picked:
 *
 *   L1 header  = `px-3` (12) + a 14px glyph centred in the 26px slot → 18
 *   banner row = `px-2`  (8) + same centring                        → 14
 *
 * A child row starts 12px inside its nest box, so the elbow's `from` is
 * `rail - 12`, and it ends at the child's own leading mark — stopping a few px
 * INTO an avatar rather than at its edge, because a 26px round face swallows
 * the last pixels anyway and a 2px leg would not render at all.
 */

/** Rail under an L1 header (`TreeSectionHeader`), at its glyph's left edge.
 *  NOTE: the class strings below are written out literally on purpose — Tailwind
 *  scans source text, so an interpolated `left-[${RAIL_L1}px]` never generates. */
const RAIL_L1 = 18;
/** Rail under a banner row (node / group / Users header). */
const RAIL_SUB = 14;

/** One `pl-3` nest box whose children hang off an L1 header's glyph edge. */
export const TREE_GUIDE_NEST_CN =
  "relative before:pointer-events-none before:absolute before:bottom-4 before:left-[18px] before:top-0 before:w-px before:bg-[var(--color-border-divider)] before:content-['']";

/** Same, for a nest whose parent is a banner row. */
export const TREE_GUIDE_NEST_SUB_CN =
  "relative before:pointer-events-none before:absolute before:bottom-4 before:left-[14px] before:top-0 before:w-px before:bg-[var(--color-border-divider)] before:content-['']";

/** Banner child of an L1 header: elbow from the rail into its glyph. */
export const SIDE_GUIDE_BANNER = { from: RAIL_L1 - 12, to: 14 };
/**
 * Entity rows (avatar mark) under a guide.
 *
 * The row's own leading pad is part of the geometry, not a stylistic choice:
 * at the default `px-2` an avatar begins 2px off the rail, so the line grazes
 * the tile and the elbow — the entire reason for the rail — is invisible. Each
 * pad lands the mark 10px right of its rail, and `to` is that edge counted
 * from the row (a nest box adds 12px before the row begins).
 */
export const SIDE_GUIDE_ROW = { from: RAIL_L1 - 12, to: 16 };
/** Entity row under an L1 header: rail 18, mark at 28. */
export const SIDE_GUIDE_ROW_PAD_CN = "pl-4";
/** Entity row under a banner row: rail 14, mark at 24. */
export const SIDE_GUIDE_ROW_SUB_PAD_CN = "pl-3";
export const SIDE_GUIDE_ROW_SUB = { from: RAIL_SUB - 12, to: 12 };

/** Rail thickness: 1px. `w-0.5` (2px) made the rail read as a column edge. */
const RAIL_W = 1;
/** Elbow corner radius, in px. */
const R = 4;

/**
 * The children block of one expanded node: the vertical rail.
 *
 * `railX` is the x of the rail, measured from the block's left edge — the
 * column the parent's own leading glyph sits in.
 */
export function TreeGuideGroup({
  railX,
  children,
  className,
  ariaLabel,
}: {
  railX: number;
  children: ReactNode;
  className?: string;
  /** Kept on the caller's `role="group"` element when it needs a label. */
  ariaLabel?: string;
}) {
  return (
    <div className={cn("relative", className)} role="group" aria-label={ariaLabel}>
      <span
        aria-hidden
        className={cn(
          "pointer-events-none absolute bottom-1 top-0 rounded-full",
          TREE_GUIDE_LINE_CN,
        )}
        style={{ left: railX, width: RAIL_W }}
      />
      {children}
    </div>
  );
}

/**
 * The elbow into one child row, from the parent's rail to that row's glyph.
 *
 * Rendered as an absolutely positioned SVG inside the row (so it must be
 * preceded by `TREE_GUIDE_ROW_CN` on the row element). The vertical leg joins
 * the rail above, the corner rounds into the horizontal leg, and the
 * horizontal leg stops at `to` — the row's icon edge, never its text.
 */
export function TreeGuideBranch({
  from,
  to,
  className,
}: {
  /** x of the parent's rail. */
  from: number;
  /** x of this row's leading glyph. */
  to: number;
  className?: string;
}) {
  const w = to - from;
  if (w <= R) return null; // no room for a corner: draw nothing rather than a smudge
  return (
    <svg
      aria-hidden
      width={w}
      height={R + 1}
      viewBox={`0 0 ${w} ${R + 1}`}
      className={cn("pointer-events-none absolute text-[var(--color-border-divider)]", className)}
      style={{ left: from, top: `calc(50% - ${R}px)` }}
    >
      <path
        d={`M0.5 0 V${R - 3.5} Q0.5 ${R} ${4} ${R} H${w}`}
        fill="none"
        stroke="currentColor"
        strokeWidth={RAIL_W}
      />
    </svg>
  );
}
