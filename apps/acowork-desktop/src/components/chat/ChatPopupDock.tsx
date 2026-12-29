/**
 * ChatPopupDock — the ONE floating surface every chat popup card sits on.
 *
 * Why this exists: the popup cards were written per-surface. The two docks
 * (`ChatAskDock`, `RoundCardDock`) hand-copied the same absolute wrapper, and
 * the projected subagent approvals were re-invented INSIDE the transcript as a
 * flat strip — a warning-coloured hairline and a tinted fill, a costume no
 * popup menu in the app wears. The menu recipe (`ComposerPlusMenu`,
 * `dropdownTheme.DROPDOWN_PANEL_CLASS`, the model / usage popovers) IS the
 * app's popup grammar: rounded frame, neutral `border-border-outer` hairline,
 * `bg-modal-surface` face, elevation shadow. This module is that grammar for
 * the chat's floating cards, so a new dock cannot drift again.
 *
 * Position: floating centred ABOVE the bottom stack. The host mounts the dock
 * inside a `relative` wrapper that spans the whole stack (todo strip + pending
 * queue + composer), so `bottom-full` lands the card above the todo strip when
 * one is open and above the composer when it is not — one anchor, no offsets.
 *
 * Size: one width for every popup card (`max-w-2xl`) and one height cap with
 * in-panel scroll (`max-h-[45vh]`): long content wraps inside the card and
 * many stacked cards scroll inside the panel, never pushing the composer
 * off-screen.
 */
import type { ReactNode } from "react";
import { cn } from "../../lib/utils";

/** The position wrapper — centred above its `relative` host, click-through
 *  except on the panel itself. */
export const CHAT_POPUP_DOCK_CN =
  "pointer-events-none absolute inset-x-0 bottom-full z-20 mb-3 flex justify-center px-4";

/** The panel material — the popup-menu recipe, verbatim: rounded frame,
 *  neutral hairline, modal surface, elevation. `chatCardChrome.test.tsx`
 *  pins these tokens; do not paint the frame with a state colour. */
export const CHAT_POPUP_PANEL_CN =
  "pointer-events-auto w-full max-w-2xl max-h-[45vh] overflow-y-auto overscroll-contain rounded-lg border border-border-outer bg-modal-surface p-2 shadow-xl";

interface ChatPopupDockProps {
  children: ReactNode;
  /** Position override for a surface with no composer to anchor above — the
   *  capsule overlay pins the dock to its bottom edge instead. `cn` merges,
   *  so the caller wins the conflicting utilities. */
  className?: string;
  testId?: string;
}

export function ChatPopupDock({ children, className, testId }: ChatPopupDockProps) {
  return (
    <div
      data-testid={testId ?? "chat-popup-dock"}
      className={cn(CHAT_POPUP_DOCK_CN, className)}
    >
      <div className={CHAT_POPUP_PANEL_CN}>
        <div className="flex flex-col gap-2">{children}</div>
      </div>
    </div>
  );
}
