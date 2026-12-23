/**
 * ADR-135 D25 N3: the one bubble a parent transcript draws for a delegation.
 *
 * A delegation is `(parent session, child session, callee, session_state,
 * latest reply)` — both edges (chat → execute, execute → worker) produce the
 * same object, so the drawing lives here and the callers only map their own
 * source onto these props. Read-only: clicking opens the child transcript
 * (`ChildSessionView`); every write entry stays on the parent surface.
 *
 * Reverse discipline (D25): this bubble never grows a fold, a follow-up
 * composer or a deliverables row — that was the retired block's grammar.
 */
import { Bot } from "lucide-react";
import { cn } from "../../lib/utils";
import { CHAT_INDENT_CSS } from "./blockLayout";
import { useTranslation } from "../../i18n/useTranslation";
import type { SubagentLiveStatus } from "../../stores/subagentCapsuleStore";

const TITLE_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.9)";
const BODY_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.85)";

export interface DelegationBubbleProps {
  /** Title-row label, e.g. `subagent:explorer` or `execute`. */
  callee: string;
  /** session_state vocabulary (ADR-049 / ADR-135 D12 U8). */
  state: SubagentLiveStatus;
  /** Latest reply preview; falls back to the state's placeholder line. */
  summary?: string;
  /** Opens the child transcript; omitted → the body is not clickable. */
  onOpen?: () => void;
}

export function DelegationBubble({
  callee,
  state,
  summary = "",
  onOpen,
}: DelegationBubbleProps) {
  const { t } = useTranslation();
  const needsAttention = state === "waiting_approval";
  const canOpen = !!onOpen;

  const bodyText = summary
    ? summary.trim().slice(0, 240)
    : state === "waiting_approval"
      ? t("subagent.bodyWaitingApproval")
      : state === "running"
        ? t("subagent.bodyRunning")
        : state === "failed"
          ? t("subagent.bodyFailed")
          : t("subagent.bodyOpenTranscript");

  return (
    <div
      className="mb-1.5 mt-1"
      style={{ marginLeft: CHAT_INDENT_CSS }}
      data-testid="subagent-job-card"
      data-status={state}
      data-attention={needsAttention ? "true" : "false"}
    >
      {/* Title / status row — same voice as Pending Jobs / shell completion. */}
      <div
        className="flex items-center gap-1.5 text-text-tertiary"
        style={{ fontSize: TITLE_FONT_SIZE }}
      >
        <Bot className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        <span className="truncate font-medium text-text-secondary">{callee}</span>
        <span
          className={cn(
            "shrink-0 rounded px-1 py-px text-10",
            needsAttention
              ? "bg-danger/15 text-danger"
              : state === "running"
                ? "bg-warning/15 text-warning"
                : state === "failed"
                  ? "bg-danger/10 text-danger"
                  : "bg-surface-muted text-fg-quiet",
          )}
        >
          {t(`subagent.status${state.charAt(0).toUpperCase()}${state.slice(1)}`)}
        </span>
        {needsAttention ? (
          <span
            className="h-1.5 w-1.5 shrink-0 rounded-full bg-danger-solid"
            data-testid="subagent-bubble-attention-dot"
            aria-label={t("subagent.needsApproval")}
          />
        ) : null}
      </div>

      {/* Card body */}
      <button
        type="button"
        disabled={!canOpen}
        className={cn(
          "mt-1.5 flex w-fit max-w-md flex-col rounded-md border px-3 py-2 text-left transition-colors",
          needsAttention
            ? "border-danger/50 bg-danger/5 ring-1 ring-danger/30"
            : "border-border-outer bg-surface-subtle hover:bg-[var(--color-accent)]/10 dark:bg-zinc-800/30 dark:hover:bg-[var(--color-accent)]/10",
          !canOpen && "cursor-default opacity-90",
        )}
        style={{ fontSize: BODY_FONT_SIZE }}
        data-testid="subagent-light-bubble"
        onClick={() => onOpen?.()}
      >
        <span className="line-clamp-3 text-text-secondary">{bodyText}</span>
      </button>
    </div>
  );
}
