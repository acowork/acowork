import { useEffect, useRef, type ReactNode } from "react";
import { cn } from "../../lib/utils";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_BODY_CLASS,
  DIALOG_GHOST_BTN_CLASS,
  DIALOG_PRIMARY_BTN_CLASS,
  DIALOG_SHEET_CLASS,
  DIALOG_ZONE_FOOTER_CLASS,
  DIALOG_ZONE_HEADER_CLASS,
} from "../../lib/dialogChrome";
import { useEscapeClose } from "../../hooks/useEscapeClose";

interface ConfirmDialogProps {
  open: boolean;
  title: string;
  message: string;
  confirmLabel?: string;
  cancelLabel?: string;
  destructive?: boolean;
  /** Extra body content (a checkbox, a hint) rendered under the message. */
  children?: ReactNode;
  onConfirm: () => void;
  onCancel: () => void;
}

export function ConfirmDialog({
  open,
  title,
  message,
  confirmLabel = "Confirm",
  cancelLabel = "Cancel",
  destructive: _destructive = false, // accepted for API back-compat; currently both branches use primary CTA
  children,
  onConfirm,
  onCancel,
}: ConfirmDialogProps) {
  const cancelRef = useRef<HTMLButtonElement>(null);

  // Focus cancel on open — keyed on `open` alone. `AgentList` passes an
  // inline `onCancel`, so listing it here re-ran `focus()` on every parent
  // re-render and stole focus from whatever the user was using.
  useEffect(() => {
    if (!open) return;
    cancelRef.current?.focus();
  }, [open]);

  // Close on Escape
  useEscapeClose(open, onCancel);

  if (!open) return null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={onCancel} />

      {/* Dialog — standard 3-row layout: header / body / footer, two
          dividers, matching PublishWizard / CloneDialog / CreateWizard. */}
      <div
        className={cn(DIALOG_SHEET_CLASS, "flex w-full max-w-sm flex-col")}
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="confirm-title"
        aria-describedby="confirm-desc"
      >
        <h3 id="confirm-title" className={DIALOG_ZONE_HEADER_CLASS}>
          {title}
        </h3>

        <div className={cn(DIALOG_BODY_CLASS, "px-5 py-4")}>
          <p id="confirm-desc">{message}</p>
          {children}
        </div>

        <div className={DIALOG_ZONE_FOOTER_CLASS}>
          <button ref={cancelRef} onClick={onCancel} className={DIALOG_GHOST_BTN_CLASS}>
            {cancelLabel}
          </button>
          <button onClick={onConfirm} className={DIALOG_PRIMARY_BTN_CLASS}>
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
}
