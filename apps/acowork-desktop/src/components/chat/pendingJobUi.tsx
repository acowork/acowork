/**
 * Shared chrome for the turn-end "Pending Jobs" strip — the **middleware** of
 * that surface, sitting between the job facts (`BackgroundShellJob` /
 * `BackgroundSubagentJob`) and the two business renderers
 * ([ChatPendingJobsRow] for shells, [ChatPendingSubagentRow] for subagents).
 *
 * Why a module instead of two copies: background work now comes in two kinds
 * with the same anatomy — a breathing title line, slim chips that open a
 * detail sheet, and a portal that must escape the virtualized row's
 * `transform` (see the sheet comment). Duplicating that anatomy per kind is
 * how the two drift into looking like two different features.
 *
 * What is NOT here: which job fields to show. A shell job has a pid and a log
 * path, a subagent has a prompt and a tool list; each business module composes
 * its own rows out of [PendingJobDetailRow] and [PendingJobChip].
 */
import { useEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { CopyButton } from "../common/CopyButton";
import { useTranslation } from "../../i18n/useTranslation";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import { cn } from "../../lib/utils";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { DIALOG_BACKDROP_CLASS, DIALOG_SHEET_CLASS } from "../../lib/dialogChrome";

/** Title line + chips. `data-pending-jobs` is the anchor tests and the
 *  scroll-height estimator look for; one per job kind. */
export function PendingJobsStrip({
  icon,
  title,
  status,
  children,
}: {
  icon: ReactNode;
  title: string;
  status: string;
  children: ReactNode;
}) {
  return (
    // select-none: clicking a chip must not drag-select the chat row —
    // that native selection shows as a black block behind the dialog.
    <div className="mb-2 ml-12 mt-1 select-none" data-pending-jobs>
      <div className="flex items-center gap-1.5 text-xs text-text-tertiary">
        <span
          className="dot-breathing h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-accent)]"
          aria-hidden="true"
        />
        {icon}
        <span>{title}</span>
        <span className="pending-jobs-status-pulse shrink-0 text-text-tertiary">
          {status}
        </span>
      </div>
      <div className="mt-1.5 flex flex-wrap items-center gap-2">{children}</div>
    </div>
  );
}

/** Same capsule as DeliverableChip — border + surface. */
export function PendingJobChip({
  icon,
  label,
  trailing,
  tooltip,
  ariaLabel,
  onOpen,
}: {
  icon: ReactNode;
  label: string;
  trailing?: string;
  tooltip?: string;
  ariaLabel: string;
  onOpen: () => void;
}) {
  return (
    <button
      type="button"
      // preventDefault on mousedown stops the browser from starting a
      // text selection in the surrounding message when the chip is clicked.
      onMouseDown={(e) => e.preventDefault()}
      onClick={() => {
        clearChatTextSelection();
        onOpen();
      }}
      title={tooltip}
      aria-label={ariaLabel}
      className={cn(
        "fixed-radius inline-flex max-w-64 items-center gap-1.5 rounded-md border border-border-outer",
        "bg-surface px-2 py-1.5 text-left text-xs text-text-primary",
        "hover:bg-[var(--color-accent)]/10",
        "outline-none focus:outline-none focus-visible:outline-none focus-visible:ring-0",
      )}
    >
      <span className="shrink-0 text-text-tertiary" aria-hidden="true">
        {icon}
      </span>
      <span className="truncate">{label}</span>
      {trailing ? (
        <span className="shrink-0 text-text-tertiary">{trailing}</span>
      ) : null}
    </button>
  );
}

export function clearChatTextSelection() {
  window.getSelection()?.removeAllRanges();
}

/**
 * Detail sheet for one running job.
 *
 * Must portal out of VirtualMessageList: rows use `transform`, which makes
 * `position: fixed` resolve against the row — the overlay then paints as a
 * black block only over that chat message instead of the viewport.
 * Layout matches AgentDetailDialog: header / body / footer, and the "has it
 * been running long" number ticks live because a still-running job is the only
 * fact on this surface that changes while nobody touches it.
 */
export function PendingJobDetailSheet({
  title,
  startedAtMs,
  onClose,
  children,
}: {
  title: string;
  startedAtMs: number;
  onClose: () => void;
  /** Rows; receives the live elapsed seconds of the job. */
  children: (elapsedSec: number) => ReactNode;
}) {
  const { t } = useTranslation();
  const closeRef = useRef<HTMLButtonElement>(null);
  const [elapsedSec, setElapsedSec] = useState(() =>
    Math.max(0, Math.floor((Date.now() - startedAtMs) / 1000)),
  );

  useEffect(() => {
    clearChatTextSelection();
    closeRef.current?.focus();
  }, []);

  useEffect(() => {
    const tick = () =>
      setElapsedSec(Math.max(0, Math.floor((Date.now() - startedAtMs) / 1000)));
    tick();
    const id = window.setInterval(tick, 1000);
    return () => window.clearInterval(id);
  }, [startedAtMs]);

  useEscapeClose(true, onClose);

  return createPortal(
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={onClose} />
      <div
        className={cn(DIALOG_SHEET_CLASS, "flex w-full max-w-md flex-col")}
        role="dialog"
        aria-modal="true"
        aria-labelledby="pending-job-title"
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-border-divider px-5 py-3 min-h-[var(--ui-dialog-zone-h)]">
          <h3
            id="pending-job-title"
            className="truncate text-sm font-semibold text-text"
          >
            {title}
          </h3>
          <button
            type="button"
            onClick={onClose}
            className="text-text-tertiary hover:text-text-tertiary"
            aria-label={t("pendingJobs.close")}
          >
            ✕
          </button>
        </div>

        {/* Body */}
        <div className="space-y-3 px-5 py-4 text-xs">
          {children(elapsedSec)}
        </div>

        {/* Footer */}
        <div className="flex items-center justify-end border-t border-border-divider px-5 py-3 min-h-[var(--ui-dialog-zone-h)]">
          <button
            ref={closeRef}
            type="button"
            onClick={onClose}
            className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
          >
            {t("pendingJobs.close")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

/** Label-over-value row inside a detail sheet. */
export function PendingJobDetailRow({
  label,
  value,
  mono = false,
}: {
  label: string;
  value: ReactNode;
  mono?: boolean;
}) {
  return (
    <div className="flex flex-col gap-0.5">
      <span className="text-xs text-text-tertiary">{label}</span>
      {typeof value === "string" ? (
        <span className={cn("text-text", mono && "font-mono text-xs")}>{value}</span>
      ) : (
        value
      )}
    </div>
  );
}

/** One-line, length-capped echo of a command or prompt for a chip. */
export function truncateOneLine(text: string, max: number): string {
  const oneLine = text.replace(/\s+/g, " ").trim();
  if (oneLine.length <= max) return oneLine;
  return `${oneLine.slice(0, max - 1)}…`;
}

/** A monospace block with a hover copy affordance (command, task prompt). */
export function PendingJobCopyBlock({
  text,
  copyLabel,
  maxHeightClass = "max-h-40",
}: {
  text: string;
  copyLabel: string;
  maxHeightClass?: string;
}) {
  return (
    <div className="group/copy relative">
      <OverlayScrollbar
        fill="flex"
        containerClassName={maxHeightClass}
        className="font-mono text-xs text-text"
      >
        <pre className="whitespace-pre-wrap break-all">{text}</pre>
      </OverlayScrollbar>
      <span className="absolute right-0 top-0 rounded bg-modal-surface opacity-0 transition-opacity group-hover/copy:opacity-100 focus-within:opacity-100">
        <CopyButton text={text} iconOnly ariaLabel={copyLabel} />
      </span>
    </div>
  );
}