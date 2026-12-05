/**
 * layoutGeometry.ts — the app's split geometry, in ONE place.
 *
 * Every top-level view (chat / pm / doc / settings / apps) is a row of
 * capsules separated by a drag handle. The numbers that decide where each
 * pane's edge lands are the gap between two capsules, the hit target
 * drawn in that gap, the gutter in front of a docked right panel and the
 * width of the two window rails.
 *
 * They used to be Tailwind literals spread over eight files — `w-0.5` in
 * the chat row, `w-1` in `SplitHandle`, `ml-1` in six panels — so the chat
 * row and the pm row disagreed by 2px and switching views moved the
 * layout sideways. The chat row's gap was widened to match the others and
 * the chat view suddenly looked looser than it had always looked; the
 * other way round the pm view would have been the one that changed. Both
 * are the same bug: the value was copied instead of shared.
 *
 * The values therefore live in `globals.css` (the `--spacing-*` family
 * next to `--spacing-nav`), because that is where the rest of the app's
 * geometry already lives and because retuning them must not mean touching
 * code. This module is the only place that reads them:
 *
 *   - `splitHandleClass` / `splitHandleHitClass` — the drag handle and
 *     its hover pill. The chat row AND `SplitHandle` (pm / doc / settings)
 *     use them, so every view's split looks and measures the same.
 *   - `paneGutterClass` — the gutter in front of a docked right panel.
 *   - `railWidthClass` — the right rail's width.
 *   - `readGeometry()` — the numbers as pixels, for the width math in
 *     `panelClamp.ts` (the overflow ladder). It reads the same custom
 *     properties the CSS does, so moving a token moves the layout AND the
 *     math together.
 *
 * The fallbacks below are the values `globals.css` declares. They are
 * what the module returns where there is no DOM to ask (unit tests), and
 * a test asserts they still match the stylesheet — the two cannot drift.
 */

/** The custom properties that hold the geometry. */
export const GEOMETRY_TOKENS = {
  /** The left navigation bar's width. */
  nav: "--spacing-nav",
  /** The window's right rail. */
  rail: "--spacing-rail",
  /** The layout gap between two capsules. */
  gap: "--spacing-split-gap",
  /** The hover / drag pill drawn across the gap. */
  hit: "--spacing-split-hit",
} as const;

export type GeometryKey = keyof typeof GEOMETRY_TOKENS;

/**
 * The values `globals.css` declares. A test reads the stylesheet and
 * asserts the two agree, so a retune in the CSS cannot leave the JS
 * fallback (and with it the width math) behind.
 */
export const GEOMETRY_FALLBACK_PX: Record<GeometryKey, number> = {
  // clean-style: no left/right icon rails, flush zones — see globals.css.
  nav: 0,
  rail: 0,
  gap: 0,
  hit: 4,
};

/** The geometry as pixels. */
export interface Geometry {
  /** Left navigation bar. */
  nav: number;
  /** Right rail. */
  rail: number;
  /** Layout gap between two capsules. */
  gap: number;
  /** Hover / drag pill width. */
  hit: number;
}

/**
 * Read the geometry from the document.
 *
 * One `getComputedStyle` call for all five tokens: the panel clamp calls
 * this while the user drags a pane, and a style resolution per token
 * would be five times the work for the same answer.
 *
 * A token that is missing or unparsable falls back to its declared
 * value rather than to zero — a zero gap would silently collapse the
 * layout, which is a worse failure than a stale number.
 */
export function readGeometry(): Geometry {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return { ...GEOMETRY_FALLBACK_PX };
  }
  const style = window.getComputedStyle(document.documentElement);
  const read = (key: GeometryKey): number => {
    const raw = style.getPropertyValue(GEOMETRY_TOKENS[key]).trim();
    const value = Number.parseFloat(raw);
    return Number.isFinite(value) ? value : GEOMETRY_FALLBACK_PX[key];
  };
  return {
    nav: read("nav"),
    rail: read("rail"),
    gap: read("gap"),
    hit: read("hit"),
  };
}

/**
 * The horizontal cost of everything in a view row that is neither a pane
 * nor sized by a pane: the nav bar, the right rail, the split handle(s)
 * and the gutter in front of the docked right panel.
 *
 * All three gaps are the SAME gap (`--spacing-split-gap`) — a capsule
 * never touches another capsule in this app, whichever view it is in —
 * so they are counted as three of them. The file handle is counted even
 * when its pane is hidden, so the fit can be a couple of pixels
 * conservative — not worth a second constant.
 */
export function chromeWidth(): number {
  const g = readGeometry();
  return g.nav + g.rail + 3 * g.gap;
}

/**
 * The drag handle between two capsules.
 *
 * The layout box is the gap itself (`--spacing-split-gap`); the pill
 * inside it is wider (`--spacing-split-hit`) and centred on the gap, so
 * the divider reads as a line and stays grabbable even though the layout
 * gap is only a couple of pixels.
 */
export const splitHandleClass =
  "group relative z-10 w-[var(--spacing-split-gap)] shrink-0 cursor-col-resize select-none";

/** The pill drawn inside a split handle (hover / drag feedback). */
export const splitHandleHitClass =
  "absolute inset-y-0 left-[var(--spacing-split-hit-offset)] w-[var(--spacing-split-hit)] rounded-full transition-colors group-hover:bg-[var(--color-accent)]/30 group-active:bg-[var(--color-accent)]/60";

/** The gutter in front of a docked right panel — the same capsule gap. */
export const paneGutterClass = "ml-[var(--spacing-split-gap)]";

/**
 * The overlay handle that resizes a docked right panel. Its pill is
 * centred on the gutter, exactly like a split handle's, so the divider
 * reads the same wherever it is drawn.
 */
export const paneResizeHandleClass =
  "group absolute left-[var(--spacing-split-hit-offset)] top-0 bottom-0 z-10 w-[var(--spacing-split-hit)] cursor-col-resize";

/** The pill drawn inside a docked panel's resize handle. */
export const paneResizeHitClass =
  "absolute inset-y-0 left-0 w-[var(--spacing-split-hit)] transition-colors group-hover:bg-[var(--color-accent)]/30 group-active:bg-[var(--color-accent)]/60";

/** The window's right rail. */
export const railWidthClass = "w-[var(--spacing-rail)]";
