// Design doc 38 §5.5: macOS screen-recording guidance.
//
// Rust emits `desktop://screenshot-permission` when a screenshot attempt was
// blocked by the TCC permission — it deliberately does *not* try to show
// anything next to the system prompt (see `src-tauri/src/screenshot/permission.rs`).
// From the second attempt on the OS stays silent for good, so this dialog is
// the only way back: walk the user to System Settings, then re-read the live
// state on demand instead of guessing that they flipped the switch.
//
// Deliberately no "don't ask again": the dialog is the whole recovery path, so
// it re-opens on every blocked attempt (the Rust gate emits per press).

import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { cn } from "../../lib/utils";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_BODY_CLASS,
  DIALOG_GHOST_BTN_CLASS,
  DIALOG_META_CLASS,
  DIALOG_PRIMARY_BTN_CLASS,
  DIALOG_SHEET_CLASS,
  DIALOG_ZONE_FOOTER_CLASS,
  DIALOG_ZONE_HEADER_CLASS,
} from "../../lib/dialogChrome";
import { useTranslation } from "../../i18n/useTranslation";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import { log } from "../../lib/logger";

const PERMISSION_EVENT = "desktop://screenshot-permission";

export function ScreenPermissionDialog() {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  /** Re-check said "granted" — the remaining step is a relaunch. */
  const [granted, setGranted] = useState(false);
  /** Re-check said "still not allowed" — inline hint, never a second dialog. */
  const [denied, setDenied] = useState(false);
  const primaryRef = useRef<HTMLButtonElement>(null);

  const close = useCallback(() => setOpen(false), []);

  useEffect(() => {
    let dispose: (() => void) | undefined;
    let cancelled = false;
    void listen(PERMISSION_EVENT, () => {
      setGranted(false);
      setDenied(false);
      setOpen(true);
    })
      .then((un) => {
        if (cancelled) un();
        else dispose = un;
      })
      .catch((err) => log.warn("[ScreenPermissionDialog] listen failed:", err));
    return () => {
      cancelled = true;
      dispose?.();
    };
  }, []);

  useEffect(() => {
    if (open) primaryRef.current?.focus();
  }, [open]);

  useEscapeClose(open, close);

  if (!open) return null;

  const openSettings = () => {
    void invoke("screenshot_open_permission_settings").catch((err) =>
      log.warn("[ScreenPermissionDialog] open settings failed:", err),
    );
  };

  const recheck = async () => {
    try {
      const ok = await invoke<boolean>("screenshot_permission_granted");
      setGranted(ok);
      setDenied(!ok);
    } catch (err) {
      log.warn("[ScreenPermissionDialog] recheck failed:", err);
      setDenied(true);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={close} />

      <div
        className={cn(DIALOG_SHEET_CLASS, "flex w-full max-w-md flex-col")}
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="screen-permission-title"
        aria-describedby="screen-permission-desc"
      >
        <h3 id="screen-permission-title" className={DIALOG_ZONE_HEADER_CLASS}>
          {t("screenshot.permission.title")}
        </h3>

        <div
          id="screen-permission-desc"
          className={cn(DIALOG_BODY_CLASS, "space-y-3 px-5 py-4")}
        >
          <p>
            {granted
              ? t("screenshot.permission.grantedBody")
              : t("screenshot.permission.body")}
          </p>
          {!granted && (
            <p className="whitespace-pre-line rounded-lg bg-surface-subtle px-3 py-2">
              {t("screenshot.permission.steps")}
            </p>
          )}
          {denied && (
            <p className={cn(DIALOG_META_CLASS, "text-warning")}>
              {t("screenshot.permission.stillBlocked")}
            </p>
          )}
        </div>

        <div className={DIALOG_ZONE_FOOTER_CLASS}>
          {granted ? (
            <button
              ref={primaryRef}
              onClick={close}
              className={DIALOG_PRIMARY_BTN_CLASS}
            >
              {t("screenshot.permission.ok")}
            </button>
          ) : (
            <>
              <button onClick={close} className={DIALOG_GHOST_BTN_CLASS}>
                {t("screenshot.permission.cancel")}
              </button>
              <button onClick={() => void recheck()} className={DIALOG_GHOST_BTN_CLASS}>
                {t("screenshot.permission.recheck")}
              </button>
              <button
                ref={primaryRef}
                onClick={openSettings}
                className={DIALOG_PRIMARY_BTN_CLASS}
              >
                {t("screenshot.permission.openSettings")}
              </button>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
