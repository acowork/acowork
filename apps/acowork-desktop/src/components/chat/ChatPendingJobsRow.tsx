/**
 * ADR-126: turn-end "Pending Jobs" row — background shell jobs still
 * running after the assistant finished the turn.
 *
 * Visual contract matches [ChatDeliverablesRow]: title line + slim chips.
 * One breathing dot on the title row only — chips/dialog stay static.
 */
import { useEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Terminal } from "lucide-react";
import { CopyButton } from "../common/CopyButton";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import type { BackgroundShellJob } from "../../stores/chatStore";
import { useTranslation } from "../../i18n/useTranslation";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import { cn } from "../../lib/utils";
import { CHAT_INDENT_CSS } from "./blockLayout";
import { DIALOG_BACKDROP_CLASS, DIALOG_SHEET_CLASS } from "../../lib/dialogChrome";

export interface ChatPendingJobsRowProps {
  jobs: BackgroundShellJob[];
}

export function ChatPendingJobsRow({ jobs }: ChatPendingJobsRowProps) {
  const { t } = useTranslation();
  const [detail, setDetail] = useState<BackgroundShellJob | null>(null);

  useEffect(() => {
    if (!detail) return;
    if (!jobs.some((j) => j.job_id === detail.job_id)) {
      setDetail(null);
    }
  }, [jobs, detail]);

  if (jobs.length === 0) return null;

  return (
    <>
      {/* select-none: clicking a chip must not drag-select the chat row —
          that native selection shows as a black block behind the dialog. */}
      <div className="mb-2 mt-1 select-none" style={{ marginLeft: CHAT_INDENT_CSS }} data-pending-jobs>
        <div className="flex items-center gap-1.5 text-xs text-text-tertiary">
          <span
            className="dot-breathing h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-accent)]"
            aria-hidden="true"
          />
          <Terminal className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>
            {jobs.length === 1
              ? t("pendingJobs.title_one")
              : t("pendingJobs.title", { count: jobs.length })}
          </span>
          <span className="pending-jobs-status-pulse shrink-0 text-text-tertiary">
            {t("pendingJobs.stillRunning")}
          </span>
        </div>

        <div className="mt-1.5 flex flex-wrap items-center gap-2">
          {jobs.map((job) => (
            <PendingJobChip
              key={job.job_id}
              job={job}
              onOpen={() => setDetail(job)}
            />
          ))}
        </div>
      </div>
      {detail ? (
        <PendingJobDetailDialog job={detail} onClose={() => setDetail(null)} />
      ) : null}
    </>
  );
}

function clearChatTextSelection() {
  window.getSelection()?.removeAllRanges();
}

/** Same capsule as DeliverableChip — border + surface. */
function PendingJobChip({
  job,
  onOpen,
}: {
  job: BackgroundShellJob;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  const summary = truncateCmd(job.command, 40);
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
      title={job.command}
      aria-label={t("pendingJobs.openDetail", { id: job.job_id })}
      className={cn(
        "fixed-radius inline-flex max-w-64 items-center gap-1.5 rounded-md border border-border-outer",
        "bg-surface px-2 py-1.5 text-left text-xs text-text-primary",
        "hover:bg-[var(--color-accent)]/10",
        "outline-none focus:outline-none focus-visible:outline-none focus-visible:ring-0",
      )}
    >
      <Terminal className="h-4 w-4 shrink-0 text-text-tertiary" aria-hidden="true" />
      <span className="truncate">{summary}</span>
      <span className="shrink-0 text-text-tertiary">{job.job_id}</span>
    </button>
  );
}

function PendingJobDetailDialog({
  job,
  onClose,
}: {
  job: BackgroundShellJob;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const closeRef = useRef<HTMLButtonElement>(null);
  const [elapsedSec, setElapsedSec] = useState(() =>
    Math.max(0, Math.floor((Date.now() - job.started_at_ms) / 1000)),
  );

  useEffect(() => {
    clearChatTextSelection();
    closeRef.current?.focus();
  }, []);

  useEffect(() => {
    const tick = () =>
      setElapsedSec(
        Math.max(0, Math.floor((Date.now() - job.started_at_ms) / 1000)),
      );
    tick();
    const id = window.setInterval(tick, 1000);
    return () => window.clearInterval(id);
  }, [job.started_at_ms]);

  useEscapeClose(true, onClose);

  // Must portal out of VirtualMessageList: rows use `transform`, which makes
  // `position: fixed` resolve against the row — the overlay then paints as a
  // black block only over that chat message instead of the viewport.
  // Layout matches the record dialogs: header / body / footer.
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
            {t("pendingJobs.detailTitle", { id: job.job_id })}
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
          <DetailRow
            label={t("pendingJobs.jobId")}
            value={
              <span className="inline-flex items-center gap-1 font-mono text-xs text-text">
                {job.job_id}
                <CopyButton text={job.job_id} iconOnly ariaLabel={t("pendingJobs.copyJobId")} />
              </span>
            }
          />
          <DetailRow label={t("pendingJobs.pid")} value={String(job.pid)} mono />
          <DetailRow
            label={t("pendingJobs.runningFor")}
            value={t("pendingJobs.runningForValue", { seconds: elapsedSec })}
          />
          <DetailRow
            label={t("pendingJobs.command")}
            value={
              <div className="group/cmd relative">
                <OverlayScrollbar maxHeight="10rem">
                  <pre className="whitespace-pre-wrap break-all font-mono text-xs text-text">
                    {job.command}
                  </pre>
                </OverlayScrollbar>
                <span className="absolute right-0 top-0 rounded bg-modal-surface opacity-0 transition-opacity group-hover/cmd:opacity-100 focus-within:opacity-100">
                  <CopyButton
                    text={job.command}
                    iconOnly
                    ariaLabel={t("pendingJobs.copyCommand")}
                  />
                </span>
              </div>
            }
          />
          {job.output_path ? (
            <DetailRow
              label={t("pendingJobs.logPath")}
              value={
                <div className="group/log flex items-start gap-1.5">
                  <span className="min-w-0 flex-1 break-all font-mono text-xs text-text">
                    {job.output_path}
                  </span>
                  <span className="shrink-0 opacity-0 transition-opacity group-hover/log:opacity-100 focus-within:opacity-100">
                    <CopyButton
                      text={job.output_path}
                      iconOnly
                      ariaLabel={t("pendingJobs.copyLogPath")}
                    />
                  </span>
                </div>
              }
            />
          ) : null}
        </div>

        {/* Footer */}
        <div className="flex items-center justify-end border-t border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]">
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

function DetailRow({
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

function truncateCmd(cmd: string, max: number): string {
  const oneLine = cmd.replace(/\s+/g, " ").trim();
  if (oneLine.length <= max) return oneLine;
  return `${oneLine.slice(0, max - 1)}…`;
}
