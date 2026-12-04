//! ListBox — the unified list container for the ACowork desktop app.
//!
//! One grammar for every list in the app (right-panel tabs, settings,
//! harness, agents, skills): either a raised "box" card (`bg-panel-block`
//! + border, used on top of the right-panel / page surfaces) or a
//! borderless "plain" stack that sits directly on the parent surface.
//!
//! Hairline dividers between direct row children are part of the container
//! contract. The tone is uniform across surfaces (zinc-200 / dark
//! zinc-700): on `panel-block` (zinc-800 in dark) a 700 hairline stays
//! visible, and on the darker right-panel surface it reads as a clear
//! separator too — an 800 hairline would all but disappear there. This is
//! the fix for the previously near-invisible snapshot / compression rows.
import type { HTMLAttributes } from "react";
import { cn } from "../../../lib/utils";

export interface ListBoxProps extends HTMLAttributes<HTMLDivElement> {
  /** box = bordered card on bg-panel-block; plain = bare stack. Default: "box". */
  variant?: "box" | "plain";
  /** Render hairline dividers between row children. Default: true. */
  dividers?: boolean;
  /** Cap the list height and make it scroll internally. A number is px; a
   *  string is any CSS length — pass a `calc()` against `--ui-font-size` when
   *  the rows are text-sized, so "3 rows" stays 3 rows at every font step
   *  (a frozen px cap shows 2 at XXL and 4 at S). */
  maxHeight?: number | string;
}

export function ListBox({
  variant = "box",
  dividers = true,
  maxHeight,
  className,
  children,
  ...rest
}: ListBoxProps) {
  return (
    <div
      className={cn(
        "min-w-0",
        variant === "box" &&
          // overflow-hidden: a rounded card must clip its children, or the
          // square hover/selected fills of the first/last row (e.g. the
          // collapsible title row) would paint over the card's top/bottom
          // rounded corners and turn them into right angles on hover.
          //
          // `dialog-radius`: a card is a frame, not a control. In capsule
          // mode it takes the dialog's corner (12px) — a 6px card beside a
          // 12px dialog reads as an older panel.
          "dialog-radius overflow-hidden rounded-md border border-border-outer bg-panel-block",
        dividers && "divide-y divide-border-divider",
        className,
      )}
      style={maxHeight !== undefined ? { maxHeight, overflowY: "auto" } : undefined}
      {...rest}
    >
      {children}
    </div>
  );
}
