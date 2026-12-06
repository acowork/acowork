/**
 * Clean-style dialog chrome — Settings / Search / New are the reference.
 *
 * Contract:
 * - Backdrop is a sibling (never `role="dialog"`) so pill-mode radius CSS
 *   cannot clip the fullscreen dimmer into a half-cut frame.
 * - The sheet owns `role="dialog"|"alertdialog"` (or `.dialog-radius` when
 *   there is no role) plus the soft 18–20px frame + deep shadow.
 * - Type scale uses `--ui-text-*` tokens, not raw `text-sm` / `text-xs`.
 */

import { interactiveHover } from "./ui-styles";

/** Fullscreen dimmer behind a modal sheet. */
export const DIALOG_BACKDROP_CLASS =
  "absolute inset-0 bg-modal-overlay backdrop-blur-[2px]";

/**
 * Frame-only chrome (radius + border + surface + shadow). Use when the
 * host already owns positioning (`relative z-10`, Modal shell, etc.) or
 * when the class rides a `containerClassName` prop.
 */
export const DIALOG_FRAME_CLASS =
  "rounded-[18px] border border-border-outer bg-modal-surface shadow-[0_24px_80px_rgba(0,0,0,0.22)]";

/**
 * Floating modal sheet frame (Settings, Confirm, wizards, account modals).
 * Compose with layout sizing (`max-w-*`, `flex`, `overflow-hidden`, …).
 */
export const DIALOG_SHEET_CLASS = `relative z-10 ${DIALOG_FRAME_CLASS}`;

/**
 * Unified Search / Create palette — same vocabulary, slightly softer
 * corner to match the prototype `#palette` (20px).
 */
export const DIALOG_PALETTE_SHEET_CLASS =
  "dialog-radius relative z-10 rounded-[20px] border border-border-outer bg-modal-surface shadow-[0_24px_80px_rgba(0,0,0,0.22)]";

/**
 * Centered auth / setup cards (full-page gates, no overlay). Same frame
 * as modal sheets; keep `.dialog-radius` so pill mode steps the corner.
 */
export const DIALOG_CARD_CLASS = `dialog-radius ${DIALOG_FRAME_CLASS}`;

/** Dialog / card title. */
export const DIALOG_TITLE_CLASS =
  "text-[length:var(--ui-font-size)] font-semibold text-text";

/** Body / message copy. */
export const DIALOG_BODY_CLASS =
  "text-[length:var(--ui-text-size)] leading-relaxed text-text-tertiary";

/** Field labels, meta rows, secondary links. */
export const DIALOG_META_CLASS =
  "text-[length:var(--ui-text-chrome)] text-text-tertiary";

/** Primary CTA — pill to match clean Settings actions. */
export const DIALOG_PRIMARY_BTN_CLASS =
  "rounded-full bg-accent-strong px-3.5 py-1.5 text-[length:var(--ui-text-chrome)] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-50 disabled:hover:opacity-50";

/** Ghost / cancel CTA. Hover is the shared accent wash (`interactiveHover`)
 *  — it used to be a neutral zinc tint, which made the app's cancel/ghost
 *  buttons the only controls that did not light up in the accent colour. */
export const DIALOG_GHOST_BTN_CLASS =
  `rounded-full px-3.5 py-1.5 text-[length:var(--ui-text-chrome)] font-medium text-text-secondary ${interactiveHover}`;

/** Header / footer band height row (Confirm-style 3-zone dialogs). */
export const DIALOG_ZONE_HEADER_CLASS =
  "flex items-center border-b border-border-divider px-5 py-3 min-h-[var(--ui-dialog-zone-h)] text-[length:var(--ui-font-size)] font-semibold text-text";

export const DIALOG_ZONE_FOOTER_CLASS =
  "flex items-center justify-end gap-2 border-t border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]";

/**
 * Height budgets after clean-style chrome. Zone titles / pill CTAs / type
 * tokens run a bit taller than the old `text-xs` + `rounded-md` sheets, so
 * fixed and max heights step up ~40px / ~6–8vh — content that fit without a
 * scrollbar before must still fit.
 */
/** Task / workflow editors — fixed height, body scrolls inside. */
export const DIALOG_EDITOR_SIZE_CLASS = "h-[600px] max-h-[90vh]";
/** History / settings-sized fixed sheets. */
export const DIALOG_LARGE_FIXED_CLASS = "h-[min(660px,90vh)]";
/** Tall wizards / libraries. */
export const DIALOG_TALL_MAX_CLASS = "max-h-[94vh]";
/** Standard create / member / harness sheets. */
export const DIALOG_STD_MAX_CLASS = "max-h-[90vh]";
/** Compact search / import / trash sheets. */
export const DIALOG_COMPACT_MAX_CLASS = "max-h-[78vh]";
/** Permission / dense form body scroll bound. */
export const DIALOG_BODY_MAX_CLASS = "max-h-[68vh]";
