/**
 * SettingsDialog — clean-style settings as a modal (prototype overlay).
 *
 * Shell is a two-column composition: flat left pill nav + main pane with
 * the section title and close. No outer "Settings" header band — that
 * used to duplicate the left list title and fight the prototype layout.
 */
import { useTranslation } from "../../i18n/useTranslation";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_LARGE_FIXED_CLASS,
  DIALOG_SHEET_CLASS,
} from "../../lib/dialogChrome";
import { cn } from "../../lib/utils";
import type { SettingsTabId } from "../../stores/layoutStore";
import { SettingsPage } from "./SettingsPage";

export function SettingsDialog({
  open,
  initialTab = "profile",
  onClose,
}: {
  open: boolean;
  initialTab?: SettingsTabId;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  useEscapeClose(open, onClose);

  if (!open) return null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={onClose} />
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t("navBar.settings")}
        className={cn(
          DIALOG_SHEET_CLASS,
          DIALOG_LARGE_FIXED_CLASS,
          "flex w-[min(820px,92vw)] overflow-hidden",
        )}
      >
        {/* Remount when the entry tab changes so the dialog lands on the
            requested section (profile vs gateway vs mcp). */}
        <SettingsPage
          key={initialTab}
          initialTab={initialTab}
          dialog
          onClose={onClose}
        />
      </div>
    </div>
  );
}
