/**
 * capsule.ts — the one shape every top-level app pane wears.
 *
 * The chat view has worn floating "capsule" panels (rounded-xl + hairline
 * border + own surface color) since the vibrancy pass; the pm / docs /
 * extensions views instead painted their own solid `bg-page-bg` plane, so
 * those views booted straight into a flat wall with no panel outlines and
 * no vibrancy showing through. This module is the shared shell both
 * languages now draw from.
 *
 * Shape only — the surface color stays with each pane, because the four
 * existing panels deliberately differ: chat body is white, right panel is
 * one step darker (it must read as a distinct raised surface), the left
 * sidebars are `nav-surface`. Append one of `bg-chat-body` / `bg-right-panel`
 * / `bg-page-bg` / `bg-nav-surface` after this constant:
 *
 *   <div className={cn(CAPSULE_PANE_CN, "bg-chat-body")}>
 *
 * `pane-radius` is a marker, not a radius: it names these top-level panes so
 * the pill mode can give the app's largest surfaces one step MORE than a
 * dialog (see the `radius-pill` rules in styles/globals.css). 12px reads as
 * soft on a 480px dialog and as square on a full-height pane — the bigger the
 * surface, the more corner it needs before the eye registers it at all.
 *
 * `min-h-0` is load-bearing: a flex child with `flex-col` and overflow
 * content must be able to shrink below its content height, or inner
 * scroll roots get pushed out of the panel instead of scrolling.
 *
 * Why a constant and not a Tailwind `@utility`: every consumer needs a
 * *different* surface token, so the reusable part is the shape, not a
 * full class list. A `@utility` would have to hardcode one background.
 */
/** clean-style: flush panels — zone by surface color only, no floating
 *  rounded frame / hairline. `pane-radius` marker kept for pill-mode
 *  compatibility; visual radius is zeroed. */
export const CAPSULE_PANE_CN =
  "pane-radius flex min-h-0 flex-col overflow-hidden rounded-none border-0";

/**
 * The shell every NESTED content panel wears — a board column, the capsule
 * around a table. Unlike the pane above it floats inside a padded view, so
 * it keeps a real corner in every radius mode: the same 14px the Settings
 * soft surface and the board cards wear.
 *
 * `dialog-radius` makes capsule mode step that corner up with every other
 * frame (18px, see styles/globals.css): a board column sits right next to the
 * General panel's `ListBox` cards, and 14px beside 18px read as two different
 * UIs in one 320px panel.
 *
 * A nested panel must NOT reach for `CAPSULE_PANE_CN`: `pane-radius` is
 * window chrome, and pill mode zeroes it (`:root.radius-pill .pane-radius`)
 * — which is exactly how the pm list capsule lost the corner its board
 * sibling kept. Name the step, don't re-spell the literal.
 */
export const NESTED_PANEL_CN =
  "dialog-radius flex min-h-0 flex-col overflow-hidden rounded-[14px]";

/**
 * The surface ladder every pane in the app walks — four steps, no fifth.
 *
 *   1. `bg-page-bg`        the view plane itself.
 *   2. SURFACE_PANEL_CN    a panel off that plane: a board column, the capsule
 *                          around a table (its toolbar / pager show this fill).
 *   3. SURFACE_HEAD_CN     the title band of a piece of content: a board card's
 *                          title strip, a table's header row, an embedded list
 *                          box. Reads as "this block has a heading".
 *   4. SURFACE_CONTENT_CN  the content body below that band: a card's detail
 *                          row, the table body, an expanded list body.
 *
 * The board has worn exactly these four since the vibrancy pass —
 * page → column (P) → card title strip (H) → card body (C). The pm list now
 * walks the same four: page → list capsule (P) → table header (H) → rows (C).
 *
 * Two rules follow from the ladder, and they are what makes separate views
 * read as one system:
 *
 *   - content never sits directly on the page (`page-bg` → body with no panel
 *     and no header step between reads as a flat wall with no boundary);
 *   - content never wears the panel's own fill (a wall of rows on the panel
 *     grey goes muddy, and the title band disappears into it).
 *
 * A pane that reaches for `bg-zinc-*` to invent a fifth step is exactly how
 * these surfaces drifted apart before. Name the step, don't re-pick a colour.
 */
export const SURFACE_PANEL_CN = "bg-right-panel";
export const SURFACE_HEAD_CN = "bg-panel-block";
export const SURFACE_CONTENT_CN = "bg-panel-inset";
