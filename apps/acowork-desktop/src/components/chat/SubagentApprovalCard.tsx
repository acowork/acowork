/**
 * SubagentApprovalCard — a subagent run's tool approval, projected onto the
 * parent surface (ADR-135 D12 U4).
 *
 * The card was drawn twice inside `ChatPanel` as a flat strip: a warning-
 * coloured border, a tinted fill and an uppercase warning label — a costume
 * the popup menus (and the sibling `AskQuestionCard`) never wear. This is the
 * same card in the shared interaction chrome (`InteractionCardShell`, the
 * shell `AskQuestionCard` wears), and it is the ONE place the projected
 * approval is composed: the dock above the composer and the capsule overlay's
 * floating panel both render this component, so the two paths cannot drift.
 *
 * Long content is the card's own problem: the preview is an arbitrary shell
 * command. Name and preview wrap (`break-words`) inside a `min-w-0` body and
 * the decision row wraps too — the card can never overflow its dock.
 */
import { ShieldCheck } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import type { ToolApprovalNeededEvent } from "../../lib/types";
import { cardButtonAccent, cardButtonNeutral } from "../../lib/ui-styles";
import { InteractionCardShell } from "./InteractionCardShell";

interface SubagentApprovalCardProps {
  approval: ToolApprovalNeededEvent;
  onDecide: (action: "allow" | "deny", approval: ToolApprovalNeededEvent) => void;
}

export function SubagentApprovalCard({ approval, onDecide }: SubagentApprovalCardProps) {
  const { t } = useTranslation();
  const preview = approval.shell_command?.preview || approval.params_summary;
  return (
    <InteractionCardShell
      icon={ShieldCheck}
      title={t("subagent.toolApproval")}
      className="w-full min-w-0"
    >
      <div className="min-w-0 text-sm text-text">
        <span className="break-words font-medium">{approval.tool_name}</span>
        {preview ? (
          <span className="ml-2 break-words text-text-secondary">{preview}</span>
        ) : null}
      </div>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <button
          type="button"
          className={cardButtonNeutral}
          onClick={() => onDecide("deny", approval)}
        >
          {t("chatView.cardReject")}
        </button>
        <button
          type="button"
          className={cardButtonAccent}
          style={{ backgroundColor: "var(--color-accent-strong)" }}
          onClick={() => onDecide("allow", approval)}
        >
          {t("chatView.cardApprove")}
        </button>
      </div>
    </InteractionCardShell>
  );
}
