/**
 * Subagent job completion — a folded card, never a bubble.
 *
 * The Runtime persists the notice as role=user (so the model wakes) tagged
 * `metadata.type = subagent_completed`; the transcript remaps it to a system
 * row. Before this card existed it fell through to the generic centered system
 * notice, which painted the *whole* result — up to 32 KB — as one wall of text
 * in the middle of the conversation.
 *
 * Shape mirrors [ShellJobCompletedCard] and CompactionCard: compact pill when
 * folded (job id + outcome + turns), bordered detail when expanded (task,
 * model, spend, result). The result is model output, so it is rendered as
 * markdown — the same renderer the bubbles use.
 */
import { useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import {
  SUBAGENT_COMPLETED_META_TYPE,
  subagentCompletedFromMeta,
  type SubagentCompletedFacts,
  type SubagentJobState,
} from "../../lib/subagentJobFacts";
import { ChatMarkdown } from "./ChatMarkdown";
import { BranchEvidence } from "./BranchEvidence";

const CARD_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.9)";
const DETAIL_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.8)";

/** Bot glyph — a job, not a terminal (that glyph belongs to shell jobs). */
function SubagentGlyph({ className }: { className?: string }) {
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

/** i18n key per terminal state — one place, so a new state cannot render raw. */
function stateKey(state: SubagentJobState): string {
  switch (state) {
    case "completed":
      return "subagentJobs.state.completed";
    case "hard_killed":
      return "subagentJobs.state.hardKilled";
    case "cancelled":
      return "subagentJobs.state.cancelled";
    case "failed":
      return "subagentJobs.state.failed";
    case "running":
      return "subagentJobs.state.running";
    default:
      return "subagentJobs.state.unknown";
  }
}

export interface SubagentCompletedCardProps extends SubagentCompletedFacts {
  /** When true, omit the transcript `ml-12` — ExploreBlock is already indented. */
  nested?: boolean;
  /** Agent-session coordinates for the `J-*` branch reads. Absent on a row
   *  written before branches existed — the card then keeps the old shape. */
  coords?: { agentInstanceId: string; sessionId: string } | null;
}

export function SubagentCompletedCard({
  jobId,
  state,
  task,
  model,
  turns,
  spentTokens,
  result,
  incomplete,
  branchId,
  goal,
  conclusion,
  nested = false,
  coords = null,
}: SubagentCompletedCardProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);

  return (
    <div className={cn(!nested && "ml-12")} data-subagent-completed>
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
        <SubagentGlyph className="h-3.5 w-3.5 shrink-0" />
        <span className="truncate">
          {t("subagentJobs.completedTitle", { id: jobId })}
        </span>
        <span
          className={cn(
            "shrink-0 opacity-80",
            incomplete && "text-warning",
          )}
        >
          · {t(stateKey(state))}
        </span>
        {turns != null ? (
          <span className="shrink-0 opacity-60">
            · {t("subagentJobs.turnsLabel", { count: turns })}
          </span>
        ) : null}
      </button>

      {open ? (
        <div
          className={cn(
            "mt-1.5 max-w-[var(--content-max-width)] border-l-2 border-border-outer pl-3 pr-2 py-2",
            nested ? "ml-2 bg-transparent" : "bg-surface-subtle",
          )}
          style={{ fontSize: DETAIL_FONT_SIZE }}
        >
          <dl className="mb-2 flex flex-wrap gap-x-4 gap-y-1 text-text-tertiary">
            {task ? (
              <div className="flex min-w-0 max-w-full flex-col">
                <dt>{t("subagentJobs.task")}</dt>
                <dd className="truncate font-mono text-text-secondary">{task}</dd>
              </div>
            ) : null}
            {model ? (
              <div className="flex flex-col">
                <dt>{t("subagentJobs.model")}</dt>
                <dd className="font-mono text-text-secondary">{model}</dd>
              </div>
            ) : null}
            {spentTokens != null ? (
              <div className="flex flex-col">
                <dt>{t("subagentJobs.spentTokens")}</dt>
                <dd className="font-mono text-text-secondary">{spentTokens}</dd>
              </div>
            ) : null}
          </dl>
          {branchId ? (
            <BranchEvidence
              branchId={branchId}
              coords={coords}
              goal={goal}
              conclusion={conclusion}
              nested={nested}
            />
          ) : result ? (
            <OverlayScrollbar maxHeight="18rem">
              <div data-subagent-result>
                <ChatMarkdown content={result} />
              </div>
            </OverlayScrollbar>
          ) : (
            <p className="text-text-tertiary">{t("subagentJobs.emptyResult")}</p>
          )}
        </div>
      ) : null}
    </div>
  );
}

/** Row adapter: metadata (authoritative) with the notice body as fallback. */
export function subagentCompletedCardProps(
  meta: Record<string, unknown> | undefined,
  content: string,
): SubagentCompletedCardProps {
  return subagentCompletedFromMeta(meta, content);
}

export { SUBAGENT_COMPLETED_META_TYPE };