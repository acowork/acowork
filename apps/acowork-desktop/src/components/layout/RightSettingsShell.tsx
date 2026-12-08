/**
 * RightSettingsShell — shared chrome for Project / Workflow / Docs settings
 * rails (clean-style).
 *
 * Geometry matches the old capsule panels: left resize gutter (unless
 * `overlay`), `CAPSULE_PANE_CN` surface, compact header + OverlayScrollbar
 * body. Content sections should use SettingsSection / SettingsRow /
 * SettingsBlock — not ListBox ExpandableRow cards.
 */

import type { ReactNode } from "react";
import { X } from "lucide-react";
import {
  paneGutterClass,
  paneResizeHandleClass,
  paneResizeHitClass,
} from "./layoutGeometry";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { interactiveHover } from "../../lib/ui-styles";

export interface RightSettingsShellProps {
  width: number;
  title: ReactNode;
  /** Service status / trash / etc. — left of the close control. */
  trailing?: ReactNode;
  onClose: () => void;
  onResizeStart?: (e: React.MouseEvent) => void;
  /** Hover drawer owns geometry — fill parent, no gutter / resize / close. */
  overlay?: boolean;
  /** Empty / no-selection body (skips the scroll padding). */
  empty?: ReactNode;
  children?: ReactNode;
  className?: string;
}

export function RightSettingsShell({
  width,
  title,
  trailing,
  onClose,
  onResizeStart,
  overlay = false,
  empty,
  children,
  className,
}: RightSettingsShellProps) {
  const { t } = useTranslation();

  return (
    <div
      className={cn(
        "relative flex shrink-0 flex-col",
        overlay ? "h-full w-full" : paneGutterClass,
        className,
      )}
      style={overlay ? undefined : { width }}
    >
      {!overlay && onResizeStart && (
        <div className={paneResizeHandleClass} onMouseDown={onResizeStart}>
          <div className={paneResizeHitClass} />
        </div>
      )}

      <div className={cn(CAPSULE_PANE_CN, "flex-1 bg-right-panel")}>
        <div className="flex min-h-[var(--ui-list-header-h)] shrink-0 items-center justify-between gap-2 px-3.5 border-b border-border-divider">
          <h2 className="min-w-0 truncate text-[length:var(--ui-font-size)] font-semibold text-text-primary">
            {title}
          </h2>
          <div className="flex shrink-0 items-center gap-0.5">
            {trailing}
            {!overlay && (
              <button
                type="button"
                onClick={onClose}
                aria-label={t("common.close")}
                className={cn(
                  "flex h-8 w-8 items-center justify-center rounded-lg text-text-secondary transition-colors hover:text-text-primary",
                  interactiveHover,
                )}
              >
                <X className="h-[18px] w-[18px]" />
              </button>
            )}
          </div>
        </div>

        {empty != null ? (
          empty
        ) : (
          <OverlayScrollbar fill="flex" className="px-3.5 pb-6 pt-1">
            {children}
          </OverlayScrollbar>
        )}
      </div>
    </div>
  );
}
