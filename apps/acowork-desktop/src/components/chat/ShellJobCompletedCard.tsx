/**
 * ADR-126: folded card for a soft-yielded shell job's completion notice.
 *
 * The Runtime persists the notice as role=user (so the model wakes), but the
 * transcript remaps it to `type=system` + `metadata.type=shell_job_completed`.
 * This card mirrors CompactionCard / ExploreBlock: compact pill when folded,
 * bordered detail when expanded — never a human chat bubble.
 */
import { useState } from "react";
import { ChevronDown, ChevronRight, Terminal } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { cn } from "../../lib/utils";
import { CHAT_INDENT_CSS } from "./blockLayout";

const CARD_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.9)";
const DETAIL_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.8)";

export interface ShellJobCompletedCardProps {
  jobId: string;
  reason: string;
  exitCode: number | null;
  command: string;
  summary: string;
  /** When true, omit the transcript indent (`CHAT_INDENT_CSS`) — ExploreBlock is already indented. */
  nested?: boolean;
}

export function ShellJobCompletedCard({
  jobId,
  reason,
  exitCode,
  command,
  summary,
  nested = false,
}: ShellJobCompletedCardProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);

  const exitLabel =
    exitCode == null
      ? reason
      : t("pendingJobs.completedExit", { code: exitCode, reason });

  return (
    <div
      style={nested ? undefined : { marginLeft: CHAT_INDENT_CSS }}
      data-shell-job-completed
    >
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className={cn(
          "inline-flex w-fit max-w-full items-center gap-1.5 rounded-md px-2.5 py-1.5",
          // Nested under Explore: transparent, same voice as the Explored
          // header — no gray pill chip.
          nested
            ? "bg-transparent text-text-tertiary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
            : "bg-surface-subtle text-text-secondary hover:bg-[var(--color-accent)]/10 dark:bg-zinc-800/30 dark:hover:bg-[var(--color-accent)]/10",
        )}
        style={{ fontSize: CARD_FONT_SIZE }}
        aria-expanded={open}
      >
        {open ? (
          <ChevronDown className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        ) : (
          <ChevronRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        )}
        <Terminal className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        <span className="truncate">
          {t("pendingJobs.completedTitle", { id: jobId })}
        </span>
        <span className="shrink-0 opacity-80">· {exitLabel}</span>
      </button>

      {open ? (
        <div
          className={cn(
            "mt-1.5 max-w-[var(--content-max-width)] border-l-2 border-border-outer pl-3 pr-2 py-2",
            nested ? "ml-2 bg-transparent" : "bg-surface-subtle",
          )}
          style={{ fontSize: DETAIL_FONT_SIZE }}
        >
          {command ? (
            <div className="mb-2">
              <div className="mb-0.5 text-text-tertiary">
                {t("pendingJobs.command")}
              </div>
              <OverlayScrollbar maxHeight="7rem">
                <pre className="whitespace-pre-wrap break-all font-mono text-11 leading-relaxed text-text-primary">
                  {command}
                </pre>
              </OverlayScrollbar>
            </div>
          ) : null}
          {summary ? (
            <div>
              <div className="mb-0.5 text-text-tertiary">
                {t("pendingJobs.completedSummary")}
              </div>
              <OverlayScrollbar maxHeight="12rem">
                <pre className="whitespace-pre-wrap break-all font-mono text-11 leading-relaxed text-text-secondary">
                  {summary}
                </pre>
              </OverlayScrollbar>
            </div>
          ) : (
            <p className="text-text-tertiary">{t("pendingJobs.completedEmpty")}</p>
          )}
        </div>
      ) : null}
    </div>
  );
}

/** Pull structured fields from JSONL / MQTT metadata (with content fallback). */
export function shellJobCompletedFromMeta(
  meta: Record<string, unknown> | undefined,
  content: string,
): ShellJobCompletedCardProps {
  const jobId =
    typeof meta?.job_id === "string" && meta.job_id
      ? meta.job_id
      : pickField(content, /job_id=(\S+)/) ?? "unknown";
  const reason =
    typeof meta?.reason === "string" && meta.reason
      ? meta.reason
      : pickField(content, /reason=(\S+)/) ?? "exited";
  const exitRaw = meta?.exit_code;
  const exitCode =
    typeof exitRaw === "number"
      ? exitRaw
      : typeof exitRaw === "string" && exitRaw !== ""
        ? Number(exitRaw)
        : (() => {
            const m = content.match(/exit_code=(\S+)/);
            if (!m || m[1] === "unknown") return null;
            const n = Number(m[1]);
            return Number.isFinite(n) ? n : null;
          })();
  const command =
    typeof meta?.command === "string"
      ? meta.command
      : pickField(content, /command=(.+)/)?.trim() ?? "";
  let summary =
    typeof meta?.summary === "string" ? meta.summary : "";
  if (!summary) {
    const markers = ["--- output (head + tail) ---", "--- output summary ---"];
    for (const marker of markers) {
      const idx = content.indexOf(marker);
      if (idx >= 0) {
        summary = content.slice(idx + marker.length).trim();
        break;
      }
    }
  }
  return { jobId, reason, exitCode, command, summary };
}

function pickField(text: string, re: RegExp): string | undefined {
  const m = text.match(re);
  return m?.[1];
}
