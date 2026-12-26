/**
 * clean-style settings content primitives (prototype `.s-block` / `.s-card` / `.s-row`).
 *
 * - Transparent section title (no filled accordion header / chevron)
 * - Soft rounded list body
 * - Rows: title left / control right on one line; optional description
 *   sits on its own full-width line underneath (never squeezed beside
 *   the control)
 *
 * `collapsible` turns the section into a two-level tree row, the same
 * grammar the left sidebar uses: the title row carries a trailing
 * chevron (`>`) and clicking it reveals the option card below. The
 * body is unmounted while collapsed, so its inner state resets.
 */

import { useState, type ReactNode } from "react";
import { ChevronRight, HelpCircle } from "lucide-react";
import { cn } from "../../lib/utils";
import { interactiveHover } from "../../lib/ui-styles";
import { Tooltip } from "../common/Tooltip";

/** A "?" affordance that explains the row it sits next to, on hover.
 *
 *  Stock [`Tooltip`] on a focusable trigger: hover (or keyboard focus) opens
 *  it, positioned and styled by the component every other hint in the app
 *  already uses.
 *
 *  `label` is the accessible name and defaults to the hint text, which reads
 *  fine to a screen reader and saves a second i18n key per call site. Pass a
 *  short `label` when the content is long or already says something else. */
export function HelpHint({ content, label }: { content: string; label?: string }) {
  return (
    <Tooltip content={content} maxWidth="320px">
      <button
        type="button"
        aria-label={label ?? content}
        className="shrink-0 rounded p-0.5 text-text-tertiary hover:text-text-secondary"
      >
        <HelpCircle size={12} />
      </button>
    </Tooltip>
  );
}

/**
 * The rounded body a section's content sits in. Exported so a surface
 * that renders the same card OUTSIDE a `SettingsSection` (the phone-pairing
 * dialog) looks identical to the settings page.
 *
 * It is the shared card, not a wash: `bg-black/[0.04]` over the dialog's
 * `modal-surface` composited to ~96% — the same fill as the plane it sat on in
 * the main window, and DARKER than it once the plane moved to `page-bg` (95) —
 * so every settings card read as a painted band with no edge. Settings and Bot
 * Setup now carry the main window's ladder (rail 92 / plane 95 / face 97 +
 * `--shadow-card`), so the card takes `cardSurface` and the container steps
 * down to the plane.
 */
export const SETTINGS_SECTION_BODY_CLASS =
  "overflow-hidden rounded-[14px] bg-card-face card-lift py-1";

export function SettingsSection({
  title,
  trailing,
  children,
  className,
  collapsible = false,
  defaultOpen = true,
  bodyClassName,
}: {
  title: ReactNode;
  trailing?: ReactNode;
  children: ReactNode;
  className?: string;
  /** Two-level tree row: title + chevron, body revealed on click. */
  collapsible?: boolean;
  /** Initial open state (collapsible only). */
  defaultOpen?: boolean;
  /** Extra classes on the soft body card (collapsible only). */
  bodyClassName?: string;
}) {
  const [open, setOpen] = useState(defaultOpen);
  const body = (
    <div className={cn(SETTINGS_SECTION_BODY_CLASS, bodyClassName)}>
      {children}
    </div>
  );
  return (
    <section className={cn("mb-[22px]", className)}>
      <div className="mb-2 flex items-center justify-between gap-2 px-0.5">
        {collapsible ? (
          <h3 className="min-w-0 flex-1">
            <button
              type="button"
              onClick={() => setOpen((v) => !v)}
              aria-expanded={open}
              // The disclosure title is a button too, so it wears the same
              // hover wash as every other control — `-mx-1 px-1` buys the
              // wash its breathing room without moving the text off the
              // header's left baseline.
              className={cn(
                "-mx-1 flex min-w-0 items-center gap-1.5 rounded px-1 text-left text-[length:var(--ui-text-size)] font-semibold text-text-tertiary transition-colors",
                interactiveHover,
              )}
            >
              <span className="truncate">{title}</span>
              <ChevronRight
                className={cn(
                  "h-3 w-3 shrink-0 text-text-tertiary transition-transform duration-150",
                  open && "rotate-90",
                )}
                aria-hidden
              />
            </button>
          </h3>
        ) : (
          <h3 className="text-[length:var(--ui-text-size)] font-semibold text-text-tertiary">{title}</h3>
        )}
        {trailing ? <div className="shrink-0">{trailing}</div> : null}
      </div>
      {collapsible ? (
        open ? body : null
      ) : (
        body
      )}
    </section>
  );
}

/** Left title / right control row inside a SettingsSection. */
export function SettingsRow({
  title,
  hint,
  description,
  control,
  className,
  /**
   * Narrow rails (PM / Docs / Bot Setup): grow the control column so
   * fields fill leftover width instead of a tiny fixed pill.
   * Settings dialog keeps the default (shrink-wrap control on the right).
   */
  controlGrow = false,
}: {
  title: ReactNode;
  /** Explanatory copy, behind a `?` on hover — the default home for anything
   *  a first-time reader needs once. Row stays one line, so a section reads as
   *  a list of settings instead of a wall of prose. */
  hint?: string;
  /** Must-stay-visible copy: units and ranges, irreversible actions, safety
   *  warnings. Anything else belongs in `hint`. */
  description?: ReactNode;
  control?: ReactNode;
  className?: string;
  controlGrow?: boolean;
}) {
  return (
    <div
      className={cn(
        "border-t border-black/[0.04] px-4 first:border-t-0 dark:border-white/[0.06]",
        // A row whose whole content is one text line plus its control is
        // already ~36px tall from the control itself; `py-3` on top of that
        // was air. Rows that carry a description keep the roomier padding —
        // two stacked text lines need it.
        description ? "py-3" : "py-2",
        className,
      )}
    >
      <div className="flex items-center justify-between gap-3">
        {/* The title keeps its own width (a squeezed one-word title cannot
            wrap, so it spills across the control — Bot Setup ▸ Details
            showed "Description" printed on top of the value); the control
            column takes the leftover width and wraps inside it. */}
        <div className={cn(controlGrow ? "min-w-0 shrink" : "shrink-0")}>
          <div className="flex items-center gap-1 text-[length:var(--ui-text-size)] font-medium text-text-primary">
            <span className="min-w-0">{title}</span>
            {hint ? <HelpHint content={hint} /> : null}
          </div>
        </div>
        {control ? (
          <div className="flex min-w-0 flex-1 justify-end">
            {controlGrow ? (
              <div className="w-full min-w-0 max-w-full">{control}</div>
            ) : (
              control
            )}
          </div>
        ) : null}
      </div>
      {description ? (
        <div className="mt-1.5 text-[length:var(--ui-text-meta)] leading-snug text-text-tertiary">
          {description}
        </div>
      ) : null}
    </div>
  );
}

/** Full-bleed padded body inside a section (swatches, radio groups, forms). */
export function SettingsBlock({
  children,
  className,
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "border-t border-black/[0.04] px-4 py-3 first:border-t-0 dark:border-white/[0.06]",
        className,
      )}
    >
      {children}
    </div>
  );
}
