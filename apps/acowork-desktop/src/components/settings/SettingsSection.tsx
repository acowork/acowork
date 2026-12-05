/**
 * clean-style settings content primitives (prototype `.s-block` / `.s-card` / `.s-row`).
 *
 * - Transparent section title (no filled accordion header / chevron)
 * - Soft rounded list body
 * - Rows: title (+ optional description) on the left, control on the right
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
}: {
  title: ReactNode;
  description?: ReactNode;
  control?: ReactNode;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "flex items-center justify-between gap-4 border-t border-black/[0.04] px-4 py-3 first:border-t-0 dark:border-white/[0.06]",
        className,
      )}
    >
      <div className="min-w-0 flex-1">
        <div className="text-[length:var(--ui-font-size)] font-medium text-text-primary">{title}</div>
        {description ? (
          <div className="mt-0.5 text-[length:var(--ui-text-size)] leading-snug text-text-tertiary">
            {description}
          </div>
        ) : null}
      </div>
      {control ? <div className="shrink-0">{control}</div> : null}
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
