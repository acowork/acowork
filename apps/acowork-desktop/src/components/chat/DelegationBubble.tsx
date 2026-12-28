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
 *
 * Shape / column: same grammar as every other agent reply on this surface —
 * the bot's face sits in the avatar column at `AVATAR_CSS`, the title shows
 * the bot's name + role, and the body shares the content column via
 * `CHAT_INDENT_CSS`. The session_state word is an arrow-tag (flat left,
 * pointed right) floated at the bubble's top-left so only the first line of
 * reply text indents beside it; later lines wrap underneath.
 */
import { cn } from "../../lib/utils";
import { AVATAR_CSS, FIXED_RADIUS_CLASS } from "../../lib/ui-styles";
import { CHAT_INDENT_CSS } from "./blockLayout";
import { bubbleShapeClass } from "./bubbleShape";
import { AgentAvatar } from "../common/AgentAvatar";
import { useTranslation } from "../../i18n/useTranslation";
import type { SubagentLiveStatus } from "../../stores/subagentCapsuleStore";

const BODY_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.85)";

const STATUS_I18N: Record<SubagentLiveStatus, string> = {
  running: "subagent.statusRunning",
  waiting_approval: "subagent.statusWaitingApproval",
  idle: "subagent.statusIdle",
  failed: "subagent.statusFailed",
  interrupted: "subagent.statusInterrupted",
};

const BODY_I18N: Record<SubagentLiveStatus, string> = {
  running: "subagent.bodyRunning",
  waiting_approval: "subagent.bodyWaitingApproval",
  idle: "subagent.bodyOpenTranscript",
  failed: "subagent.bodyFailed",
  interrupted: "subagent.bodyInterrupted",
};

/** Arrow-tag palette — solid fill, dark ink on the chevron ribbon. */
const STATUS_NOTE_CLASS: Record<SubagentLiveStatus, string> = {
  running: "bg-amber-400 text-amber-950 dark:bg-amber-400 dark:text-amber-950",
  waiting_approval: "bg-rose-400 text-rose-950 dark:bg-rose-400 dark:text-rose-950",
  idle: "bg-emerald-400 text-emerald-950 dark:bg-emerald-400 dark:text-emerald-950",
  failed: "bg-red-500 text-white dark:bg-red-500 dark:text-white",
  interrupted: "bg-stone-400 text-stone-950 dark:bg-stone-400 dark:text-stone-950",
};

export interface DelegationBubbleAvatar {
  agentId: string;
  /** Bot display name — title row primary label. */
  displayName?: string;
  /** Bot role — title row secondary line (VirtualMessageList grammar). */
  role?: string | null;
  avatarUrl?: string | null;
  builtinAvatarId?: string | null;
  version?: string | null;
}

export interface DelegationBubbleProps {
  /**
   * Fallback title when the bot's display name is unknown, and the specialist
   * label on the execute→worker edge (e.g. `subagent:explorer`).
   */
  callee: string;
  /** session_state vocabulary (ADR-049 / ADR-135 D12 U8). */
  state: SubagentLiveStatus;
  /** Latest reply preview; falls back to the state's placeholder line. */
  summary?: string;
  /** Opens the child transcript; omitted → the body is not clickable. */
  onOpen?: () => void;
  /** The bot that owns this delegation — face + name + role in the header. */
  avatar?: DelegationBubbleAvatar;
}

export function DelegationBubble({
  callee,
  state,
  summary = "",
  onOpen,
  avatar,
}: DelegationBubbleProps) {
  const { t } = useTranslation();
  const needsAttention = state === "waiting_approval";
  const canOpen = !!onOpen;

  const bodyText = summary
    ? summary.trim().slice(0, 240)
    : t(BODY_I18N[state]);

  const titleName = avatar?.displayName?.trim() || callee;
  const titleRole = avatar?.role?.trim() || null;

  return (
    <div
      className="mb-1.5 mt-1"
      data-testid="subagent-job-card"
      data-status={state}
      data-attention={needsAttention ? "true" : "false"}
    >
      {/* Avatar + name/role — same header grammar as VirtualMessageList. */}
      <div className="mb-1.5 flex items-center gap-2">
        {avatar ? (
          <AgentAvatar
            agentId={avatar.agentId}
            displayName={avatar.displayName}
            avatarUrl={avatar.avatarUrl}
            builtinAvatarId={avatar.builtinAvatarId}
            version={avatar.version ?? undefined}
            size={AVATAR_CSS}
            className="shrink-0"
          />
        ) : (
          <div className="shrink-0" style={{ width: AVATAR_CSS, height: AVATAR_CSS }} />
        )}
        <div className="flex min-w-0 flex-col">
          <span className="truncate text-xs font-medium text-text-tertiary">
            {titleName}
          </span>
          {titleRole ? (
            <span className="truncate text-10 leading-tight text-text-tertiary">
              {titleRole}
            </span>
          ) : null}
        </div>
        {needsAttention ? (
          <span
            className="h-1.5 w-1.5 shrink-0 rounded-full bg-danger-solid"
            data-testid="subagent-bubble-attention-dot"
            aria-label={t("subagent.needsApproval")}
          />
        ) : null}
      </div>

      {/* Peer bubble — arrow-tag floats top-left (flush with the top edge) so
          only the first line of reply text sits beside it; later lines wrap
          underneath. `fixed-radius` opts out of radius-pill on <button>. */}
      <button
        type="button"
        disabled={!canOpen}
        className={cn(
          FIXED_RADIUS_CLASS,
          // `block` + float (not flex): text must wrap under the tag. Cap
          // height with overflow rather than line-clamp — `-webkit-box`
          // would BFC beside the float and indent every line.
          "block w-fit max-w-[var(--content-max-width)] overflow-hidden px-3 py-2 text-left transition-colors",
          bubbleShapeClass("peer"),
          needsAttention
            ? "bg-danger/5 ring-1 ring-danger/30"
            : "bg-chat-bubble hover:bg-[var(--color-accent)]/10",
          !canOpen && "cursor-default opacity-90",
        )}
        style={{
          marginLeft: CHAT_INDENT_CSS,
          fontSize: BODY_FONT_SIZE,
          // ~3 lines of wrapped body text.
          maxHeight: "calc(1.35em * 3 + 1rem)",
        }}
        data-testid="subagent-light-bubble"
        onClick={() => onOpen?.()}
      >
        <span
          className={cn(
            // Arrow tag: flat left, pointed right. `-mt-2` cancels the
            // bubble's `py-2` so the ribbon sits flush on the top edge;
            // float-left so lines 2+ wrap underneath instead of staying indented.
            "float-left -mt-2 mr-2 py-0.5 pl-1.5 pr-2.5 text-10 font-semibold tracking-wide leading-tight",
            STATUS_NOTE_CLASS[state],
          )}
          style={{
            clipPath: "polygon(0 0, calc(100% - 6px) 0, 100% 50%, calc(100% - 6px) 100%, 0 100%)",
          }}
          data-testid="subagent-status-note"
        >
          {t(STATUS_I18N[state])}
        </span>
        {/* Inline so it flows around the float; do not use block / -webkit-box. */}
        <span className="text-text-secondary">{bodyText}</span>
      </button>
    </div>
  );
}
