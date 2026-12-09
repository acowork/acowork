// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// The title bar's empty middle — one capsule naming whatever the middle
// pane is showing.
//
// Why: the bar's centre zone was blank in every view, so the window never
// said what you were looking at. The capsule answers that in one glance:
// the bot you are talking to (face + name), the group you are in (group
// glyph + name), or the section you are browsing (its icon + its word).
//
// It reads the stores itself rather than taking props: the answer is a
// function of the selection (agent / group) and the section, all of which
// already live in stores. Only `view` comes in as a prop — the active
// NavView is AppLayout's local state, not a store.

import { useMemo } from "react";
import {
  AppWindow,
  ChevronDown,
  FileText,
  FolderKanban,
  LayoutDashboard,
  MessagesSquare,
  Workflow,
} from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useAgentStore } from "../../stores/agentStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useAuthStore } from "../../stores/authStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { interactiveHover } from "../../lib/ui-styles";
import { usePendingReviewCount } from "./usePendingReviewCount";
import { AgentAvatar } from "../common/AgentAvatar";
import { GroupAvatarStack } from "../chat/GroupAvatarStack";
import { MemberAvatar, useResolvedMembers } from "../../views/pm/pmMembers";
import type { PmProjectMember } from "../../lib/pm-types";
import type { ChatSessionInfo } from "../../stores/chatSessionStore";
import type { NavView } from "../../lib/types";

/** One capsule shape for every case — only the content differs. */
const CAPSULE_CN =
  "inline-flex h-8 max-w-[24rem] items-center gap-2 rounded-full border border-border-divider bg-nav-surface px-3 text-sm font-medium text-text-primary";

export function TopContextCapsule({ view }: { view: NavView }) {
  const { t } = useTranslation();
  const selectedAgentId = useAgentStore((s) => s.selectedAgentId);
  const agentMeta = useAgentStore((s) =>
    s.selectedAgentId ? s.agents[s.selectedAgentId]?.meta : undefined,
  );
  const activeGroupId = useProjectGroupStore((s) => s.activeGroupId);
  const group = useProjectGroupStore((s) =>
    s.activeGroupId
      ? (s.groups.find((g) => g.session_id === s.activeGroupId) ??
        s.dms.find((d) => d.session_id === s.activeGroupId) ??
        null)
      : null,
  );
  const pane = usePmWorkflowStore((s) => s.activePane);
  const setPanelsDialogOpen = useLayoutStore((s) => s.setPanelsDialogOpen);
  const setActivePanelTab = useLayoutStore((s) => s.setActivePanelTab);
  const gridOpen = useLayoutStore((s) => s.chatGridOpen);
  // 待审批的任务：胶囊上挂一颗红点，用户点进来就能直接看到要裁决的卡片。
  const pendingReview = usePendingReviewCount(
    view === "chat" ? selectedAgentId : null,
  );

  // ── A section (Projects / Workflows / Docs / Apps) ──
  // `projects` and `workflows` share one NavView; the pane tells them apart.
  if (view === "projects") {
    // 工作台是一页三张卡片，不是某个容器 —— 顶栏胶囊跟着它走时不能再显示
    // 「项目」，否则标题说的是一件事、页面是另一件。
    if (pane === "dashboard") {
      return (
        <div data-testid="top-context-capsule" className={CAPSULE_CN}>
          <LayoutDashboard className="h-4.5 w-4.5 shrink-0" aria-hidden />
          <span className="min-w-0 truncate">{t("pm.dashboard")}</span>
        </div>
      );
    }
    const isWorkflow = pane === "workflows";
    const Icon = isWorkflow ? Workflow : FolderKanban;
    return (
      <div data-testid="top-context-capsule" className={CAPSULE_CN}>
        <Icon className="h-4.5 w-4.5 shrink-0" aria-hidden />
        <span className="min-w-0 truncate">
          {isWorkflow ? t("pm.workflows") : t("navBar.projects")}
        </span>
      </div>
    );
  }
  if (view === "docs") {
    return (
      <div data-testid="top-context-capsule" className={CAPSULE_CN}>
        <FileText className="h-4.5 w-4.5 shrink-0" aria-hidden />
        <span className="min-w-0 truncate">{t("navBar.docs")}</span>
      </div>
    );
  }
  if (view === "extensions" || view === "app") {
    return (
      <div data-testid="top-context-capsule" className={CAPSULE_CN}>
        <AppWindow className="h-4.5 w-4.5 shrink-0" aria-hidden />
        <span className="min-w-0 truncate">{t("navBar.extensions")}</span>
      </div>
    );
  }
  if (view !== "chat") return null;

  // ── The multi-chat grid ──
  // No capsule at all: the grid IS the "what am I looking at" — every chat in
  // the left list on one screen — so naming one of them up here would point at
  // a chat the reader is not in. The capsule comes back with the fullscreen
  // surface (`chatGridOpen` is cleared by opening a card).
  if (gridOpen) return null;

  // ── A bot ──
  // A bot wins over a group: the stores keep them mutually exclusive, but the
  // agent selection is the one the middle pane actually renders.
  // The bot capsule is the entry to the agent-panels dialog (Setup / Status /
  // Memory / Tasks). Two class names are load-bearing:
  //   - `pointer-events-auto`: the title bar wraps this capsule in a
  //     `pointer-events-none` centring layer, so without it the button would
  //     paint but never receive the click;
  //   - `fixed-radius`: the pill-radius rule in styles/globals.css squares off
  //     any <button> with a direct <img> child (the avatar), which turned the
  //     capsule into a rounded rectangle. The marker sits in that rule's
  //     `:not()` list, so `rounded-full` stays in charge.
  if (selectedAgentId && agentMeta) {
    return (
      <button
        type="button"
        data-testid="top-context-capsule"
        onClick={() => {
          // A dot means "a card is waiting for YOUR decision" — open the
          // dialog on that page instead of making the user hunt for it.
          // Decided HERE, not in the dialog: this capsule holds the count
          // already, while the dialog only starts fetching one after it
          // mounts, so deciding there would open on the remembered page and
          // then snap to Tasks a round trip later.
          if (pendingReview > 0) setActivePanelTab("tasks");
          setPanelsDialogOpen(true);
        }}
        aria-haspopup="dialog"
        title={t("rightPanel.panelsDialog")}
        className={`${CAPSULE_CN} fixed-radius pointer-events-auto pl-1 transition-colors ${interactiveHover}`}
      >
        <AgentAvatar
          agentId={selectedAgentId}
          displayName={agentMeta.name}
          avatarUrl={agentMeta.avatar ?? null}
          version={agentMeta.version ?? null}
          builtinAvatarId={agentMeta.builtin_avatar ?? null}
          size={24}
          className="shrink-0"
        />
        <span className="min-w-0 truncate">{agentMeta.name}</span>
        {pendingReview > 0 && (
          <span
            aria-hidden
            data-testid="top-capsule-review-dot"
            className="h-2 w-2 shrink-0 rounded-full bg-[var(--color-destructive)]"
          />
        )}
        <ChevronDown className="h-3.5 w-3.5 shrink-0 text-text-tertiary" aria-hidden />
      </button>
    );
  }

  // ── A group / DM ──
  // Split into its own component: the member resolution it needs is hook-based
  // (and loads the account directory), so it must not run in the section views
  // above, which return before it.
  if (activeGroupId) {
    return <GroupCapsule group={group} sessionId={activeGroupId} />;
  }

  // Nothing selected — the middle pane is the empty chat. Say so rather than
  // leaving the bar blank.
  return (
    <div data-testid="top-context-capsule" className={CAPSULE_CN}>
      <MessagesSquare className="h-4.5 w-4.5 shrink-0" aria-hidden />
      <span className="min-w-0 truncate">{t("navBar.chat")}</span>
    </div>
  );
}

/** A group or a 1:1 DM: the composite member grid for a group, the peer's own
 *  face for a DM — plus the name. */
function GroupCapsule({
  group,
  sessionId,
}: {
  group: ChatSessionInfo | null;
  sessionId: string;
}) {
  const me = useAuthStore((s) => s.account?.user_id ?? "");
  const isDm = group?.kind === "user_user";
  const participants = group?.participants;
  const members = useMemo<PmProjectMember[]>(
    () =>
      (participants ?? []).map((p) => ({
        instance_id: p.id,
        kind: p.identity === "human" ? "user" : "agent",
        added_at: "",
      })),
    [participants],
  );
  const resolved = useResolvedMembers(members);
  const peer = isDm ? resolved.find((m) => m.instance_id !== me) : undefined;
  const label = group?.title || peer?.displayName || sessionId.slice(0, 8);

  return (
    <div data-testid="top-context-capsule" className={`${CAPSULE_CN} pl-1`}>
      {peer ? (
        <MemberAvatar member={peer} size={24} className="shrink-0" />
      ) : (
        <GroupAvatarStack participants={participants} size={24} />
      )}
      <span className="min-w-0 truncate">{label}</span>
    </div>
  );
}
