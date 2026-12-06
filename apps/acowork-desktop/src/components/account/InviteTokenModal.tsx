/**
 * One-time invite-token display (ADR-076 §决策 6).
 *
 * Shown after an admin creates a password-less account or resets a
 * password. The token is the only way the owner can complete first
 * login, so it must be copyable and shown exactly once (the Gateway
 * stores only its SHA-256).
 */

import { useState } from "react";
import { Check, Copy } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { copyText } from "../../lib/clipboard";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_BODY_CLASS,
  DIALOG_PRIMARY_BTN_CLASS,
  DIALOG_SHEET_CLASS,
  DIALOG_ZONE_FOOTER_CLASS,
  DIALOG_ZONE_HEADER_CLASS,
} from "../../lib/dialogChrome";
import { cn } from "../../lib/utils";
import { StyledInput } from "../common/StyledInput";

interface InviteTokenModalProps {
  open: boolean;
  token: string;
  /** Account the token belongs to, for the explanatory line. */
  username?: string;
  onClose: () => void;
}

export function InviteTokenModal({ open, token, username, onClose }: InviteTokenModalProps) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);

  if (!open) return null;

  const copy = async () => {
    const ok = await copyText(token);
    if (ok) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={onClose} />
      <div
        className={cn(DIALOG_SHEET_CLASS, "flex w-full max-w-sm flex-col")}
        role="dialog"
        aria-modal="true"
      >
        <h3 className={DIALOG_ZONE_HEADER_CLASS}>{t("account.inviteTokenTitle")}</h3>

        <div className="flex flex-col gap-3 px-5 py-4">
          <p className={DIALOG_BODY_CLASS}>
            {username
              ? t("account.inviteTokenHintFor", { name: username })
              : t("account.inviteTokenHint")}
          </p>
          <div className="flex items-center gap-2">
            <StyledInput readOnly value={token} fontMono onFocus={(e) => e.target.select()} />
            <button
              type="button"
              onClick={copy}
              className="flex shrink-0 items-center gap-1 rounded-full border border-border-outer px-2.5 py-1.5 text-[length:var(--ui-text-chrome)] text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
            >
              {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
              {copied ? t("account.copied") : t("account.copy")}
            </button>
          </div>
        </div>

        <div className={DIALOG_ZONE_FOOTER_CLASS}>
          <button type="button" onClick={onClose} className={DIALOG_PRIMARY_BTN_CLASS}>
            {t("account.done")}
          </button>
        </div>
      </div>
    </div>
  );
}
