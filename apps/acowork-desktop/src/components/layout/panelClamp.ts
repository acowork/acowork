/**
 * panelClamp.ts — who pays when the chat-view row outgrows the viewport.
 *
 * The chat view is a flex row in which every pane is rigid (`shrink-0` plus a
 * fixed inline width) except ChatPanel (`flex-1`, `min-w-[288px]`). So
 * ChatPanel absorbs the first `available - 288` pixels of pressure on its own,
 * and once it is pinned at its minimum there is nothing left that can give:
 * opening the right panel, dragging a pane wider or shrinking the window past
 * that point makes the row overflow the window.
 *
 * The overflow is resolved here, in one place, by a fixed sacrifice order
 * rather than by "shrink whichever pane is widest":
 *
 *   1. file pane  — its content wraps and scrolls, so a lost pixel costs the
 *      least there; it is also the pane users drag to the max, i.e. the one
 *      most likely to *be* the surplus.
 *   2. right pane — only when the file pane has bottomed out, and only down to
 *      what is needed to fit. Never more: the user just clicked to open it, so
 *      shrinking it beyond the deficit contradicts the action that caused it.
 *   3. nothing    — both at their minimum means the window is simply too
 *      narrow for this combination. The row clips instead of every pane
 *      becoming unreadable; that is an honest failure, not a bug.
 *
 * AgentList is deliberately not in the ladder. It is the app's only agent
 * navigation, and width is a bad proxy for "who can pay": a 400px list is the
 * widest pane on a small window, yet giving up 140px of it destroys
 * navigability while 140px from the file pane only reflows text. Paying the
 * bill with the leftmost pane is exactly the bug this module exists to stop.
 *
 * `fitPanesToViewport` is pure and idempotent — call it with already-fitted
 * widths and it returns them untouched — so AppLayout can run it on every
 * layout-relevant state change without risking an update loop.
 */
import { chromeWidth } from "./layoutGeometry";

/** Narrowest usable file pane. */
export const MIN_FILE_WIDTH = 200;
/** Narrowest usable right panel. */
export const MIN_RIGHT_WIDTH = 200;
/** ChatPanel's `min-w-[...]` — below this the collapsed toolbar breaks.
 *
 * 338 = toolbar's own `min-w-[264px]` (everything in the left cluster
 * folded to icon-only) + 24 of `px-3` inside the toolbar + 50 of
 * `mx-6` (24px each side) + 1px border on each side of the input
 * container. Below this the toolbar overflows the input container
 * and the right cluster gets clipped by the panel's `overflow-hidden`.
 * Kept in lock-step with `CHAT_PANEL_SHELL_CN` in ChatPanel.tsx —
 * the right cluster's own width is now MEASURED at runtime (see
 * `data-toolbar-cluster="right"`), so future right-cluster buttons
 * no longer require editing either of these numbers; only an outer
 * chrome change does. */
export const MIN_CHAT_WIDTH = 338;

/**
 * Horizontal cost of everything in the row that is neither a pane nor sized by
 * a pane: the nav bar + the right rail + the two split handles + the docked
 * right panel's gutter.
 *
 * Every one of those numbers is a token in `globals.css`
 * (`--spacing-nav` / `--spacing-rail` / `--spacing-split-gap` — the three
 * capsule gaps in a view row are all that one gap), so the ledger cannot
 * drift away from the layout it is accounting for: `chromeWidth()` reads
 * the same custom properties the CSS does. It used to be a hand-written
 * `100` next to a hand-written `48` for the nav bar, while the nav bar is
 * really 52px wide (`--spacing-nav`) — the ledger was 4px optimistic
 * before anyone noticed.
 *
 * The file handle and right gutter are counted even when their panes are
 * hidden, so the fit can be a few pixels conservative. Not worth branching
 * a second constant over.
 */
export { chromeWidth };

/**
 * ── The file pane's upper bound ────────────────────────────────────────────
 *
 * There is deliberately **no fixed pixel ceiling**. The file pane holds
 * previews of things that were sized for a browser window — an `https://` page
 * or a workspace `.html` in the address-bar browser (ADR-112) — and a hard cap
 * makes those render narrower than the window can afford: content reflows into
 * a phone-like column while 1000px of desktop sits unused. A 900px cap was
 * exactly that bug.
 *
 * What must stay readable is only ChatPanel, so the bound is what remains once
 * every other fixed part of the row has been paid for: `MIN_CHAT_WIDTH` is the
 * entire budget of pressure the file pane may apply. Drag the pane wider than
 * that and the ceiling stops it — not a number picked by hand.
 *
 * Keep every write path on this one function (initial state, first-open
 * auto-size, window-resize scaling, drag, and the overflow ladder above): the
 * cap used to be duplicated in four places with four slightly different
 * formulas, which is how it drifted.
 */
export interface FileCeilingInput {
  /** Live viewport width in CSS pixels. */
  windowWidth: number;
  sidebarWidth: number;
  /**
   * Width the right panel actually occupies. Pass 0 when it is not rendered —
   * the caller owns that condition, same as for `fitPanesToViewport`.
   */
  rightWidth: number;
}

/** Widest the file pane may get: everything but ChatPanel's floor is spoken for. */
export function filePaneCeiling({ windowWidth, sidebarWidth, rightWidth }: FileCeilingInput): number {
  return Math.max(
    windowWidth - chromeWidth() - sidebarWidth - rightWidth - MIN_CHAT_WIDTH,
    MIN_FILE_WIDTH,
  );
}

/**
 * Clamp a candidate file-pane width into `[MIN_FILE_WIDTH, ceiling]`.
 *
 * A non-finite candidate (a corrupt or absent `localStorage` value) collapses
 * to the floor — callers that have a default should test for it first and use
 * the default, because "200px" is a valid width but rarely the intended one.
 */
export function clampFileWidth(candidate: number, ceiling: number): number {
  if (!Number.isFinite(candidate)) return MIN_FILE_WIDTH;
  return Math.min(Math.max(Math.round(candidate), MIN_FILE_WIDTH), Math.max(ceiling, MIN_FILE_WIDTH));
}

export interface InitialFileWidthInput {
  /** Width the user last dragged to, or null when nothing was recorded. */
  storedWidth: number | null;
  /** The row's budget — `filePaneCeiling` for the current window. */
  ceiling: number;
  /** What to use when there is no recorded width. */
  fallbackWidth: number;
}

/**
 * How wide to make the file pane when the surface is (re)built: on mount, and
 * again on the first file opened after the last tab closed.
 *
 * Order of preference, and why it is not "whatever was stored":
 *   - **A width the user dragged to wins.** It is the only recorded intent,
 *     and with the fixed cap gone that intent spans hundreds of pixels, so
 *     silently substituting the default is a visible loss.
 *   - **Otherwise the caller's fallback** — 450 on mount, and the fair split
 *     below on a first open.
 *
 * Either way the row's ceiling applies last, so restoring a width from a wider
 * window can never reach the overflow ladder's doorstep.
 */
export function initialFileWidth({ storedWidth, ceiling, fallbackWidth }: InitialFileWidthInput): number {
  const wanted = storedWidth != null && Number.isFinite(storedWidth) ? storedWidth : fallbackWidth;
  return clampFileWidth(wanted, ceiling);
}

export interface SharedPaneSplitInput {
  /** Live viewport width in CSS pixels. */
  windowWidth: number;
  /** Width of the agent list on the left. */
  sidebarWidth: number;
  /** Width the right panel actually occupies — 0 when it is not rendered. */
  rightWidth: number;
}

/**
 * The fair split between the file pane and the chat pane.
 *
 * The two panes sit side by side in the chat-view row and SHARE it: ChatPanel
 * is `flex-1` and the file pane is `shrink-0` with a fixed width, so whatever
 * the file pane does not take, the chat pane gets.
 *
 * A fair split gives each of them HALF of the width they share. The chat
 * pane's floor (`MIN_CHAT_WIDTH`) is a floor, not a bonus: it is subtracted
 * from the shared width only to decide whether a 50/50 split would starve
 * the chat pane, and the surplus goes back into the split. Subtracting it
 * and then halving the remainder would leave the chat pane permanently
 * wider than the file pane by exactly that floor — which is the bug this
 * function first shipped with.
 *
 * Both floors are floors, not targets: when the shared width cannot give
 * both panes their minimum, the file pane takes what it needs up to its own
 * floor and the overflow ladder (`fitPanesToViewport`) resolves the rest.
 */
export function sharedFilePaneWidth({
  windowWidth,
  sidebarWidth,
  rightWidth,
}: SharedPaneSplitInput): number {
  const shared = windowWidth - chromeWidth() - sidebarWidth - rightWidth;
  // Not enough for both panes at their floors: the file pane takes its
  // floor and the ladder sorts out the deficit.
  if (shared < MIN_CHAT_WIDTH + MIN_FILE_WIDTH) return MIN_FILE_WIDTH;
  // A 50/50 split — but the chat pane's floor wins when half would starve
  // it, and the file pane's floor wins when half would be below its own.
  const half = Math.floor(shared / 2);
  return Math.min(Math.max(half, MIN_FILE_WIDTH), shared - MIN_CHAT_WIDTH);
}

export interface PaneFitInput {
  /** Live viewport width in CSS pixels. */
  windowWidth: number;
  sidebarWidth: number;
  fileWidth: number;
  /**
   * Width the right panel actually occupies. Pass 0 when it is not rendered
   * (collapsed, or no agent selected) — the caller owns that condition because
   * it also owns the JSX that renders the panel.
   */
  rightWidth: number;
}

export interface PaneFitResult {
  fileWidth: number;
  rightWidth: number;
}

/**
 * Shrink the file pane, then the right pane, until the row fits the viewport.
 * Returns the inputs unchanged when there is no overflow.
 */
export function fitPanesToViewport({
  windowWidth,
  sidebarWidth,
  fileWidth,
  rightWidth,
}: PaneFitInput): PaneFitResult {
  const surplus =
    windowWidth - chromeWidth() - MIN_CHAT_WIDTH - sidebarWidth - fileWidth - rightWidth;
  if (surplus >= 0) return { fileWidth, rightWidth };

  const deficit = -surplus;
  const fromFile = Math.min(deficit, Math.max(fileWidth - MIN_FILE_WIDTH, 0));
  const fromRight = Math.min(deficit - fromFile, Math.max(rightWidth - MIN_RIGHT_WIDTH, 0));
  return { fileWidth: fileWidth - fromFile, rightWidth: rightWidth - fromRight };
}
