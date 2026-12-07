/**
 * "Connect to your phone" — the phone-pairing card as a standalone dialog,
 * opened from the sidebar's account menu.
 *
 * The body is the SAME card Settings → My Profile renders (`PairingCardBody`),
 * so the two surfaces cannot drift: one implementation of the generate /
 * countdown / refresh cycle, one set of strings, one look.
 */
import { useTranslation } from "../../i18n/useTranslation";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import { DIALOG_BACKDROP_CLASS, DIALOG_SHEET_CLASS } from "../../lib/dialogChrome";
import { cn } from "../../lib/utils";
import { PairingCardBody } from "./PairingCard";
import { SettingsBlock, SETTINGS_SECTION_BODY_CLASS } from "./SettingsSection";

export function ConnectPhoneDialog({
  open,
  onClose,
}: {
  open: boolean;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  useEscapeClose(open, onClose);

  if (!open) return null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4">
      <div className={DIALOG_BACKDROP_CLASS} onClick={onClose} />
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t("settings.pairingTitle")}
        className={cn(DIALOG_SHEET_CLASS, "w-full max-w-sm overflow-hidden")}
      >
        <header className="flex items-center justify-between border-b border-border-divider px-5 py-3 min-h-[var(--ui-dialog-zone-h)]">
          <h3 className="text-sm font-semibold text-text">{t("settings.pairingTitle")}</h3>
          <button
            type="button"
            onClick={onClose}
            className="rounded px-1.5 text-sm leading-none text-text-tertiary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
            aria-label={t("common.close")}
          >
            ×
          </button>
        </header>
        {/* The soft section body + block, exactly as the settings page
            renders the card — same surface, same padding. */}
        <div className={SETTINGS_SECTION_BODY_CLASS}>
          <SettingsBlock>
            {/* The user opened the dialog to scan, so mint the code right
                away instead of making them press "Show QR code" first. */}
            <PairingCardBody autoStart />
          </SettingsBlock>
        </div>
        <footer className="flex items-center justify-end border-t border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]">
          <button
            type="button"
            onClick={onClose}
            className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
          >
            {t("common.close")}
          </button>
        </footer>
      </div>
    </div>
  );
}
