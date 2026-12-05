/**
 * Change-password modal (ADR-076 §决策 6).
 *
 * `POST /api/auth/change-password` requires the old password and, on
 * success, the Gateway revokes the caller's whole refresh family — so the
 * store reloads into LoginView afterwards. This modal only collects the
 * two inputs and surfaces a policy/credential error.
 */

import { useEffect, useState, type FormEvent } from "react";
import { useAuthStore } from "../../stores/authStore";
import { useTranslation } from "../../i18n/useTranslation";
import { AuthApiError } from "../../lib/auth-api";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_GHOST_BTN_CLASS,
  DIALOG_META_CLASS,
  DIALOG_PRIMARY_BTN_CLASS,
  DIALOG_SHEET_CLASS,
  DIALOG_ZONE_FOOTER_CLASS,
  DIALOG_ZONE_HEADER_CLASS,
} from "../../lib/dialogChrome";
import { cn } from "../../lib/utils";
import { StyledInput } from "../common/StyledInput";

interface ChangePasswordModalProps {
  open: boolean;
  onClose: () => void;
}

export function ChangePasswordModal({ open, onClose }: ChangePasswordModalProps) {
  const { t } = useTranslation();
  const changePassword = useAuthStore((s) => s.changePassword);
  const [oldPassword, setOldPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      setOldPassword("");
      setNewPassword("");
      setConfirm("");
      setError(null);
      setBusy(false);
    }
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [open, onClose]);

  if (!open) return null;

  const mismatch = confirm.length > 0 && confirm !== newPassword;
  const canSubmit =
    oldPassword.length > 0 && newPassword.length > 0 && !mismatch && !busy;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!canSubmit) return;
    setBusy(true);
    setError(null);
    try {
      await changePassword(oldPassword, newPassword);
      // On success the store reloads the app; nothing more to do here.
    } catch (err) {
      setError(
        err instanceof AuthApiError ? err.message : t("account.changePasswordFailed"),
      );
      setBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={onClose} />
      <form
        onSubmit={submit}
        className={cn(DIALOG_SHEET_CLASS, "flex w-full max-w-sm flex-col")}
        role="dialog"
        aria-modal="true"
      >
        <h3 className={DIALOG_ZONE_HEADER_CLASS}>{t("account.changePasswordTitle")}</h3>

        <div className="flex flex-col gap-3 px-5 py-4">
          <label className={cn("flex flex-col gap-1", DIALOG_META_CLASS)}>
            {t("account.oldPassword")}
            <StyledInput
              type="password"
              value={oldPassword}
              onChange={(e) => setOldPassword(e.target.value)}
              autoComplete="current-password"
              autoFocus
              disabled={busy}
            />
          </label>
          <label className={cn("flex flex-col gap-1", DIALOG_META_CLASS)}>
            {t("account.newPassword")}
            <StyledInput
              type="password"
              value={newPassword}
              onChange={(e) => setNewPassword(e.target.value)}
              autoComplete="new-password"
              disabled={busy}
            />
          </label>
          <label className={cn("flex flex-col gap-1", DIALOG_META_CLASS)}>
            {t("account.confirmPassword")}
            <StyledInput
              type="password"
              value={confirm}
              onChange={(e) => setConfirm(e.target.value)}
              autoComplete="new-password"
              disabled={busy}
            />
          </label>
          {mismatch && (
            <p className="text-[length:var(--ui-text-chrome)] text-danger-icon">
              {t("account.passwordMismatch")}
            </p>
          )}
          {error && (
            <p role="alert" className="text-[length:var(--ui-text-chrome)] text-danger-icon">
              {error}
            </p>
          )}
        </div>

        <div className={DIALOG_ZONE_FOOTER_CLASS}>
          <button type="button" onClick={onClose} className={DIALOG_GHOST_BTN_CLASS}>
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={!canSubmit} className={DIALOG_PRIMARY_BTN_CLASS}>
            {busy ? t("account.saving") : t("account.changePassword")}
          </button>
        </div>
      </form>
    </div>
  );
}
