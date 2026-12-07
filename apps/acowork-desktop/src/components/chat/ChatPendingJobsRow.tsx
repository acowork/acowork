/**
 * ADR-126: turn-end "Pending Jobs" row — background shell jobs still
 * running after the assistant finished the turn.
 *
 * Visual contract matches [ChatDeliverablesRow]: title line + slim chips.
 * The chrome (strip, chip, detail sheet) lives in [pendingJobUi] because the
 * subagent jobs render the same way; this module owns only the shell facts —
 * command, pid, log path.
 */
import { useEffect, useState } from "react";
import { Terminal } from "lucide-react";
import { CopyButton } from "../common/CopyButton";
import type { BackgroundShellJob } from "../../stores/chatStore";
import { useTranslation } from "../../i18n/useTranslation";
import {
  PendingJobChip,
  PendingJobCopyBlock,
  PendingJobDetailRow,
  PendingJobDetailSheet,
  PendingJobsStrip,
  truncateOneLine,
} from "./pendingJobUi";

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
      <PendingJobsStrip
        icon={<Terminal className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />}
        title={
          jobs.length === 1
            ? t("pendingJobs.title_one")
            : t("pendingJobs.title", { count: jobs.length })
        }
        status={t("pendingJobs.stillRunning")}
      >
        {jobs.map((job) => (
          <PendingJobChip
            key={job.job_id}
            icon={<Terminal className="h-4 w-4 shrink-0 text-text-tertiary" aria-hidden="true" />}
            label={truncateOneLine(job.command, 40)}
            trailing={job.job_id}
            tooltip={job.command}
            ariaLabel={t("pendingJobs.openDetail", { id: job.job_id })}
            onOpen={() => setDetail(job)}
          />
        ))}
      </PendingJobsStrip>
      {detail ? (
        <PendingJobDetailDialog job={detail} onClose={() => setDetail(null)} />
      ) : null}
    </>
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
  return (
    <PendingJobDetailSheet
      title={t("pendingJobs.detailTitle", { id: job.job_id })}
      startedAtMs={job.started_at_ms}
      onClose={onClose}
    >
      {(elapsedSec) => (
        <>
          <PendingJobDetailRow
            label={t("pendingJobs.jobId")}
            value={
              <span className="inline-flex items-center gap-1 font-mono text-xs text-text">
                {job.job_id}
                <CopyButton
                  text={job.job_id}
                  iconOnly
                  ariaLabel={t("pendingJobs.copyJobId")}
                />
              </span>
            }
          />
          <PendingJobDetailRow
            label={t("pendingJobs.pid")}
            value={String(job.pid)}
            mono
          />
          <PendingJobDetailRow
            label={t("pendingJobs.runningFor")}
            value={t("pendingJobs.runningForValue", { seconds: elapsedSec })}
          />
          <PendingJobDetailRow
            label={t("pendingJobs.command")}
            value={
              <PendingJobCopyBlock
                text={job.command}
                copyLabel={t("pendingJobs.copyCommand")}
              />
            }
          />
          {job.output_path ? (
            <PendingJobDetailRow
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
        </>
      )}
    </PendingJobDetailSheet>
  );
}