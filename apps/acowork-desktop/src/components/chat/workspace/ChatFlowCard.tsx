/**
 * One node on the chat workspace flow canvas.
 *
 * Capsule (pill) chrome wraps the avatar on the left — same nested-circle
 * reading as the composer capsule — then name / role. No transcript on the
 * node; the canvas is an identity map.
 */
import { Users } from "lucide-react";
import { AgentAvatar } from "../../common/AgentAvatar";
import { OutlineBrainIcon, FilledBrainIcon } from "../../common/BrainIcon";
import { OutlineChatIcon } from "../../common/ChatIcon";
import { GroupAvatarStack } from "../GroupAvatarStack";
import { cn } from "../../../lib/utils";
import { cardSurface, CONTROL_SURFACE_CLASS } from "../../../lib/ui-styles";
import { useProjectGroupStore } from "../../../stores/projectGroupStore";
import { useTranslation } from "../../../i18n/useTranslation";
import type { LaidOutNode } from "./flowTypes";

const ROOT_AVATAR = 52;
const MID_AVATAR = 44;
const LEAF_AVATAR = 28;

export function ChatFlowCard({
  node,
  hot,
  onPath,
  dimmed,
  onHover,
  onLeave,
  onOpen,
}: {
  node: LaidOutNode;
  hot: boolean;
  onPath: boolean;
  dimmed: boolean;
  onHover: () => void;
  onLeave: () => void;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  const groupSession = useProjectGroupStore((s) =>
    node.groupSessionId
      ? (s.groups.find((g) => g.session_id === node.groupSessionId) ??
        s.dms.find((g) => g.session_id === node.groupSessionId) ??
        null)
      : null,
  );

  const isRoot = node.kind === "agent" || node.kind === "group";
  const isMid = node.kind === "member";
  const isLeaf = node.kind === "chat" || node.kind === "exec";
  const avatarPx = isRoot ? ROOT_AVATAR : isMid ? MID_AVATAR : LEAF_AVATAR;

  return (
    <button
      type="button"
      data-testid={`chat-flow-card-${node.id}`}
      data-flow-card=""
      data-flow-kind={node.kind}
      className={cn(
        CONTROL_SURFACE_CLASS,
        // Same raised face + `.card-lift` as workflow nodes / bot roots —
        // leaf chat/exec used to be a bordered `panel-block` wash, so shadow
        // mode only lifted the parents. One surface for every capsule.
        cardSurface,
        // Capsule: full stadium ends, avatar sits inside the left pad.
        // cardSurface brings rounded-[14px]; force the stadium on top.
        // No overflow-hidden: the unread corner dot sits just outside the
        // stadium (same as the Chat-strip avatar) and must not be clipped.
        "absolute flex items-center gap-2.5 !rounded-full text-left transition-[opacity,box-shadow] duration-150",
        isLeaf ? "pl-1 pr-3" : "pl-1.5 pr-4",
        (hot || onPath) && "ring-2 ring-text/20",
        dimmed && "opacity-35",
      )}
      style={{
        left: node.x,
        top: node.y,
        width: node.w,
        height: node.h,
        ...(node.live
          ? {
              outline:
                "1px solid color-mix(in srgb, var(--color-accent) 35%, transparent)",
            }
          : null),
      }}
      onPointerEnter={onHover}
      onPointerLeave={onLeave}
      onClick={(e) => {
        e.stopPropagation();
        onOpen();
      }}
    >
      {node.kind === "group" && groupSession ? (
        <span
          className={cn(
            "block shrink-0",
            // Same turn cue as the Chat strip avatars (`AgentList`): the face
            // spins while any child exec is mid-turn.
            node.live && "animate-[spin_2.5s_linear_infinite] motion-reduce:animate-none",
          )}
        >
          <GroupAvatarStack
            participants={groupSession.participants ?? []}
            size={avatarPx}
          />
        </span>
      ) : node.kind === "group" ? (
        <span
          className="flex shrink-0 items-center justify-center rounded-full bg-black/[0.06] text-text-tertiary dark:bg-white/10"
          style={{ width: avatarPx, height: avatarPx }}
        >
          <Users className="h-5 w-5" />
        </span>
      ) : node.agentId && (isRoot || isMid) ? (
        <span
          className={cn(
            "block shrink-0",
            node.live && "animate-[spin_2.5s_linear_infinite] motion-reduce:animate-none",
          )}
        >
          <AgentAvatar
            agentId={node.agentId}
            displayName={node.title}
            avatarUrl={node.avatar}
            version={node.version}
            builtinAvatarId={node.builtinAvatar}
            size={avatarPx}
          />
        </span>
      ) : (
        <span
          className={cn(
            "inline-flex shrink-0 items-center justify-center rounded-full text-text-tertiary",
            "bg-black/[0.06] dark:bg-white/10",
          )}
          style={{ width: avatarPx, height: avatarPx }}
          aria-label={
            node.kind === "chat" ? t("chatWorkspace.chat") : t("chatWorkspace.exec")
          }
        >
          {node.kind === "chat" ? (
            <OutlineChatIcon className="h-3.5 w-3.5" aria-hidden />
          ) : node.live ? (
            <FilledBrainIcon className="h-3.5 w-3.5 animate-pulse" aria-hidden />
          ) : (
            <OutlineBrainIcon className="h-3.5 w-3.5" aria-hidden />
          )}
        </span>
      )}

      <span className="min-w-0 flex-1 py-1">
        <span
          className={cn(
            "block truncate font-medium text-text",
            isRoot ? "text-[14px]" : "text-xs",
          )}
        >
          {node.title}
        </span>
        {node.subtitle ? (
          <span className="mt-0.5 block truncate text-[11px] text-text-tertiary">
            {node.subtitle}
          </span>
        ) : null}
      </span>

      {node.live ? (
        <span
          className="mr-1 shrink-0 rounded-full px-2 py-0.5 text-[10px] font-medium"
          style={{
            background: "color-mix(in srgb, var(--color-accent) 14%, transparent)",
            color: "var(--color-accent)",
          }}
        >
          {t("chatWorkspace.live")}
        </span>
      ) : null}
      {node.unread ? (
        <span
          aria-hidden
          data-testid="chat-flow-unread"
          className="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full bg-[var(--color-destructive)]"
        />
      ) : null}
    </button>
  );
}
