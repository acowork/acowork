/**
 * clean-style settings content primitives (prototype `.s-block` / `.s-card` / `.s-row`).
 *
 * - Transparent section title (no filled accordion header / chevron)
 * - Soft rounded list body
 * - Rows: title left / control right on one line; optional description
 *   sits on its own full-width line underneath (never squeezed beside
 *   the control)
 */

import type { ReactNode } from "react";
import { cn } from "../../lib/utils";

export function SettingsSection({
  title,
  trailing,
  children,
  className,
}: {
  title: ReactNode;
  trailing?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <section className={cn("mb-[22px]", className)}>
      <div className="mb-2 flex items-center justify-between gap-2 px-0.5">
        <h3 className="text-[length:var(--ui-text-size)] font-semibold text-text-tertiary">{title}</h3>
        {trailing ? <div className="shrink-0">{trailing}</div> : null}
      </div>
      <div className="overflow-hidden rounded-[14px] bg-black/[0.04] py-1 dark:bg-white/[0.07]">
        {children}
      </div>
    </section>
  );
}

/** Left title / right control row inside a SettingsSection. */
export function SettingsRow({
  title,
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
  description?: ReactNode;
  control?: ReactNode;
  className?: string;
  controlGrow?: boolean;
}) {
  return (
    <div
      className={cn(
        "border-t border-black/[0.04] px-4 py-3 first:border-t-0 dark:border-white/[0.06]",
        className,
      )}
    >
      <div className="flex items-center justify-between gap-3">
        <div className={cn("min-w-0", controlGrow ? "shrink" : "flex-1")}>
          <div className="text-[length:var(--ui-font-size)] font-medium text-text-primary">
            {title}
          </div>
        </div>
        {control ? (
          <div
            className={cn(
              controlGrow ? "flex min-w-0 flex-1 justify-end" : "shrink-0",
            )}
          >
            {controlGrow ? (
              <div className="w-full min-w-0 max-w-full">{control}</div>
            ) : (
              control
            )}
          </div>
        ) : null}
      </div>
      {description ? (
        <div className="mt-1.5 text-[length:var(--ui-text-size)] leading-snug text-text-tertiary">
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
