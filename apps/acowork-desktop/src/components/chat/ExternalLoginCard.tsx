/**
 * Vendor-login hint card for external_vendor_auth ui_profile (design 40 §6).
 * Presentational only — detection / retry live with the caller.
 */

import { useTranslation } from "../../i18n/useTranslation";

export interface ExternalLoginCardProps {
  engineKind?: string;
  /** i18n key from Profile `account.login_hint_i18n`; falls back to generic copy. */
  loginHintI18n?: string | null;
  onDismiss?: () => void;
}

export function ExternalLoginCard({
  engineKind,
  loginHintI18n,
  onDismiss,
}: ExternalLoginCardProps) {
  const { t } = useTranslation();
  const hint = loginHintI18n
    ? t(loginHintI18n, {
        defaultValue: t("external.login.genericHint"),
      })
    : t("external.login.genericHint");

  return (
    <div
      className="mx-3 mb-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-raised)] px-3 py-2.5 text-sm text-[var(--text-secondary)]"
      role="status"
      data-testid="external-login-card"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <div className="font-medium text-[var(--text-primary)]">
            {t("external.login.title")}
          </div>
          <p className="leading-snug">{hint}</p>
          {engineKind ? (
            <p className="text-xs text-[var(--text-tertiary)]">{engineKind}</p>
          ) : null}
        </div>
        {onDismiss ? (
          <button
            type="button"
            className="shrink-0 text-xs text-[var(--text-tertiary)] hover:text-[var(--text-secondary)]"
            onClick={onDismiss}
          >
            {t("external.login.dismiss")}
          </button>
        ) : null}
      </div>
    </div>
  );
}
