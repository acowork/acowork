/**
 * ADR-129 §7 — one archived stretch of work, as a card in the timeline.
 *
 * Why a card and not the old bubbles: after archiving, the transcript's own
 * messages are still there on disk (the log is never split), so the chat *could*
 * keep painting every archived round as if nothing happened. That would be a
 * lie by omission — the model no longer has those messages, it has the catalog.
 * The card is the honest shape: a folded summary that says "this stretch is
 * archived, here is what it concluded", expandable back to the evidence and then
 * to the original rows.
 *
 * Three levels, matching the read API:
 *
 * ```text
 * L1  folded   B-00007 · 已归档 12 轮 · 14:20
 * L2  open     a goal/conclusion bubble pair + the located evidence list
 * L3  deeper   the archived rows, verbatim, 50 at a time
 * ```
 *
 * L1 costs what the list request already returned; L2 and L3 are requests made
 * when the user opens them ([`BranchEvidence`]). Nothing is prefetched.
 */
import { useState } from "react";
import { Archive, ChevronDown, ChevronRight } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import {
  splitBrief,
  type BranchCardFacts,
  type BranchCoords,
} from "../../lib/branchCards";
import { BranchEvidence } from "./BranchEvidence";

const CARD_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.9)";

export interface BranchCardProps extends BranchCardFacts {
  /** L2 supplied by the tool call's own arguments — an archive card opened
   *  straight from `context_archive` needs no detail request. */
  evidence?: string[];
  /** `null` when the timeline could not resolve the agent session — the card
   *  then folds to the plain `goal → conclusion` line and offers no expansion. */
  coords: BranchCoords | null;
}

/** `2026-12-08T03:10:44.000Z` → the reader's local `14:20`. */
function clockOf(at: string): string {
  const d = new Date(at);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

export function BranchCard({ id, brief, messages, at, coords, evidence }: BranchCardProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const { goal, conclusion } = splitBrief(brief);
  const clock = clockOf(at);

  return (
    <div className="ml-12" data-branch-card={id}>
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className={cn(
          "inline-flex w-fit max-w-full items-center gap-1.5 rounded-md px-2.5 py-1.5",
          "bg-surface-subtle text-text-secondary hover:bg-[var(--color-accent)]/10",
          "dark:bg-zinc-800/30 dark:hover:bg-[var(--color-accent)]/10",
        )}
        style={{ fontSize: CARD_FONT_SIZE }}
        aria-expanded={open}
      >
        {open ? (
          <ChevronDown className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        ) : (
          <ChevronRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        )}
        <Archive className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        <span className="shrink-0 font-mono">{id}</span>
        {/* The round count is scraped from the tool result's prose, so a
            reworded result leaves it 0 — showing nothing beats showing
            "archived 0 rounds". ponytail: prose-scraped, upgrade path is to
            carry `messages` in the tool result's structured payload. */}
        {messages > 0 ? (
          <span className="shrink-0 opacity-80">
            · {t("branches.archivedRounds", { count: messages })}
          </span>
        ) : null}
        {clock ? <span className="shrink-0 opacity-60">· {clock}</span> : null}
        {!open ? (
          <span className="truncate opacity-80" data-branch-brief>
            {conclusion || goal}
          </span>
        ) : null}
      </button>

      {open ? (
        <div className="mt-1.5 max-w-[var(--content-max-width)]">
          {/* The bubble pair: the user's goal on the left, the assistant's
              conclusion on the right-of-it, exactly the shape the design chose
              so a reader recognises the stretch as one exchange. */}
          {goal ? (
            <div
              className="mb-1 ml-2 w-fit max-w-full rounded-md bg-surface-subtle px-2.5 py-1.5 text-text-secondary"
              style={{ fontSize: CARD_FONT_SIZE }}
              data-branch-goal-bubble
            >
              {goal}
            </div>
          ) : null}
          {conclusion ? (
            <div
              className="mb-1 w-fit max-w-full rounded-md border border-border-outer px-2.5 py-1.5 text-text-primary"
              style={{ fontSize: CARD_FONT_SIZE }}
              data-branch-conclusion-bubble
            >
              {conclusion}
            </div>
          ) : null}

          <BranchEvidence
            branchId={id}
            coords={coords}
            showBubbles={false}
            nested
            evidence={evidence}
          />
        </div>
      ) : null}
    </div>
  );
}