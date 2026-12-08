/**
 * ADR-129 §7 — a finished branch, as a card in the timeline.
 *
 * ARCHIVES no longer come through here: the Runtime expands one into a `goal`
 * user bubble and a `conclusion` assistant bubble inside `/messages`, so the
 * chat paints the pair the log-adjacent stream sent. This card is what a
 * SUBAGENT completion notice renders, plus the shared L2/L3 drill-down.
 *
 * Three levels, matching the read API:
 *
 * ```text
 * L1  folded   J-00003 · 14:20 · brief
 * L2  open     the goal/conclusion pair + the located evidence list
 * L3  deeper   the archived rows, verbatim, 50 at a time
 * ```
 *
 * L1 costs what the list request already returned; L2 and L3 are requests made
 * when the user opens them ([`BranchEvidence`]). Nothing is prefetched.
 */
import { useState } from "react";
import { Archive, ChevronDown, ChevronRight } from "lucide-react";
import { cn } from "../../lib/utils";
import {
  splitBrief,
  type BranchCardFacts,
  type BranchCoords,
} from "../../lib/branchCards";
import { BranchEvidence } from "./BranchEvidence";

const CARD_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.9)";

export interface BranchCardProps extends BranchCardFacts {
  /** L2 already in hand (a subagent notice carries its own evidence), so the
   *  card opens without a request. Absent → L2 fetches the contract by id. */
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

export function BranchCard({ id, brief, at, coords, evidence }: BranchCardProps) {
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