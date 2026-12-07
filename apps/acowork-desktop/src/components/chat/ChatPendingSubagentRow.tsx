/**
 * Turn-end "Pending Jobs" row, subagent half — a subagent job that is still
 * running, shown where the shell jobs show (same chrome, see [pendingJobUi]).
 *
 * Why it exists: a spawned subagent returns its `job_id` in one tool result and
 * then says nothing until the completion notice. While the host session sits
 * idle waiting, the transcript used to show nothing at all, so a reader could
 * not tell "working in the background" from "finished and forgot to answer".
 * The chip names the task; opening it shows the brief, the model and the tools
 * the job was given, plus how long it has been running.
 *
 * The job's *result* is not here — it arrives as the completion notice and is
 * rendered by [SubagentCompletedCard].
 */
import { useEffect, useState } from "react";
import { CopyButton } from "../common/CopyButton";
import type { BackgroundSubagentJob } from "../../stores/chatStore";
import { useTranslation } from "../../i18n/useTranslation";
import {
  PendingJobChip,
  PendingJobCopyBlock,
  PendingJobDetailRow,
  PendingJobDetailSheet,
  PendingJobsStrip,
  truncateOneLine,
} from "./pendingJobUi";

/** Bot glyph — the same family of shapes the agent avatars use, not a terminal. */
function SubagentIcon({ className }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
    >
      <rect x="4" y="8" width="16" height="12" rx="3" />
      <path d="M12 8V4" />
      <circle cx="9" cy="14" r="1" />
      <circle cx="15" cy="14" r="1" />
    </svg>
  );
}

export interface ChatPendingSubagentRowProps {
  jobs: BackgroundSubagentJob[];
}

export function ChatPendingSubagentRow({ jobs }: ChatPendingSubagentRowProps) {
  const { t } = useTranslation();
  const [detail, setDetail] = useState<BackgroundSubagentJob | null>(null);

  // A job that ends leaves this list — its chip (and any open sheet) goes with
  // it, and the completion card takes over. Same lifecycle rule as shells.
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
        icon={<SubagentIcon className="h-3.5 w-3.5 shrink-0" />}
        title={
          jobs.length === 1
            ? t("subagentJobs.title_one")
            : t("subagentJobs.title", { count: jobs.length })
        }
        status={t("pendingJobs.stillRunning")}
      >
        {jobs.map((job) => (
          <PendingJobChip
            key={job.job_id}
            icon={<SubagentIcon className="h-4 w-4 shrink-0 text-text-tertiary" />}
            label={truncateOneLine(job.task, 40)}
            trailing={job.job_id}
            tooltip={job.task}
            ariaLabel={t("subagentJobs.openDetail", { id: job.job_id })}
            onOpen={() => setDetail(job)}
          />
        ))}
      </PendingJobsStrip>
      {detail ? (
        <SubagentJobDetailSheet job={detail} onClose={() => setDetail(null)} />
      ) : null}
    </>
  );
}

function SubagentJobDetailSheet({
  job,
  onClose,
}: {
  job: BackgroundSubagentJob;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  return (
    <PendingJobDetailSheet
      title={t("subagentJobs.detailTitle", { id: job.job_id })}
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
            label={t("pendingJobs.runningFor")}
            value={t("pendingJobs.runningForValue", { seconds: elapsedSec })}
          />
          <PendingJobDetailRow
            label={t("subagentJobs.model")}
            value={job.model}
            mono
          />
          <PendingJobDetailRow
            label={t("subagentJobs.tools")}
            value={
              job.tools.length > 0
                ? job.tools.join(", ")
                : t("subagentJobs.noTools")
            }
            mono
          />
          <PendingJobDetailRow
            label={t("subagentJobs.task")}
            value={
              <PendingJobCopyBlock
                text={job.prompt}
                copyLabel={t("subagentJobs.copyTask")}
                maxHeightClass="max-h-56"
              />
            }
          />
        </>
      )}
    </PendingJobDetailSheet>
  );
}