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

import { useMemo, type ReactNode } from "react";
import {
  AppWindow,
  FileText,
  FolderKanban,
  LayoutDashboard,
  MessagesSquare,
  Minimize2,
  Workflow,
} from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useAgentStore } from "../../stores/agentStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { useAuthStore } from "../../stores/authStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { goDocHomeInDocsView } from "../../lib/docOpen";
import { interactiveHover } from "../../lib/ui-styles";
import { usePendingReviewCount } from "./usePendingReviewCount";
import { AgentAvatar } from "../common/AgentAvatar";
import { GroupAvatarStack } from "../chat/GroupAvatarStack";
import { MemberAvatar, sessionMembers, useResolvedMembers } from "../../views/pm/pmMembers";
import type { ChatSessionInfo } from "../../stores/chatSessionStore";
import type { NavView } from "../../lib/types";

/** One capsule shape for every case — only the content differs. */
const CAPSULE_CN =
  "inline-flex h-8 max-w-[24rem] items-center rounded-full border border-border-divider bg-nav-surface text-sm font-medium text-text-primary";

/**
 * Fold the fullscreen conversation back into the grid — the pill's trailing
 * segment, where the panels chevron used to sit.
 *
 * One control, not two: the capsule and this button share one border and one
 * background, the way the segments of a single control read. Two bordered pills
 * side by side looked like two unrelated things, and a bare icon next to a
 * bordered pill looked like a stray. Trailing, because that is where a pill's
 * "one more thing you can do here" affordance lives — it held the panels chevron
 * before, and a chevron that opens a dialog rather than a menu was a lie anyway.
 *
 * It has to be a SEGMENT rather than a child of the capsule: the capsule is a
 * `<button>` (it opens the panels dialog) and buttons do not nest.
 */
function CollapseButton() {
  const { t } = useTranslation();
  const setChatGridOpen = useLayoutStore((s) => s.setChatGridOpen);
  const label = t("chatWorkspace.minimize");
  return (
    <button
      type="button"
      data-testid="chat-minimize"
      aria-label={label}
      title={label}
      onClick={() => setChatGridOpen(true)}
      className={`mr-1 grid h-6 w-6 shrink-0 place-items-center rounded-full text-text-tertiary transition-colors ${interactiveHover}`}
    >
      <Minimize2 className="h-3.5 w-3.5" aria-hidden />
    </button>
  );
}

/**
 * The chat pill: [whatever names the conversation][fold].
 *
 * `pointer-events-auto` because the title bar wraps this in a
 * `pointer-events-none` centring layer; `fixed-radius` opts out of the
 * pill-radius rule in `styles/globals.css` that squares off a button with a
 * direct `<img>` child (the avatar) — the marker sits in that rule's `:not()`
 * list, so `rounded-full` stays in charge.
 */
function ChatCapsuleRow({ children }: { children: ReactNode }) {
  return (
    <div className={`${CAPSULE_CN} pointer-events-auto fixed-radius gap-1 pl-0`}>
      {children}
      <CollapseButton />
    </div>
  );
}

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
  const selectWorkflow = usePmWorkflowStore((s) => s.selectWorkflow);
  const selectProject = usePmProjectStore((s) => s.selectProject);
  const requestNavView = useLayoutStore((s) => s.requestNavView);
  const requestExtensionsHome = useLayoutStore((s) => s.requestExtensionsHome);
  const setHostedAppId = useLayoutStore((s) => s.setHostedAppId);
  const setPanelsDialogOpen = useLayoutStore((s) => s.setPanelsDialogOpen);
  const setActivePanelTab = useLayoutStore((s) => s.setActivePanelTab);
  const gridOpen = useLayoutStore((s) => s.chatGridOpen);
  // 待审批的任务：胶囊上挂一颗红点，用户点进来就能直接看到要裁决的卡片。
  const pendingReview = usePendingReviewCount(
    view === "chat" ? selectedAgentId : null,
  );

  /** Apps home = the card shelves (no card detail, no focused hosted app). */
  const goAppsHome = () => {
    setHostedAppId(null);
    requestExtensionsHome();
    requestNavView("extensions");
  };

  // ── A section (Projects / Workflows / Docs / Apps) ──
  // `projects` and `workflows` share one NavView; the pane tells them apart.
  //
  // The section capsule is a HOME button: on a secondary page (a project, a
  // workflow, an open doc, an app detail) it takes the reader back to that
  // section's card list. Before it only named the section.
  if (view === "projects") {
    // 工作台是一页三张卡片，不是某个容器 —— 顶栏胶囊跟着它走时不能再显示
    // 「项目」，否则标题说的是一件事、页面是另一件。
    if (pane === "dashboard") {
      return (
        <div data-testid="top-context-capsule" className={`${CAPSULE_CN} gap-2 px-3`}>
          <LayoutDashboard className="h-4.5 w-4.5 shrink-0" aria-hidden />
          <span className="min-w-0 truncate">{t("pm.dashboard")}</span>
        </div>
      );
    }
    const isWorkflow = pane === "workflows";
    const Icon = isWorkflow ? Workflow : FolderKanban;
    return (
      <button
        type="button"
        data-testid="top-context-capsule"
        onClick={() => (isWorkflow ? selectWorkflow(null) : selectProject(null))}
        className={`${CAPSULE_CN} pointer-events-auto cursor-pointer gap-2 px-3 transition-colors ${interactiveHover}`}
      >
        <Icon className="h-4.5 w-4.5 shrink-0" aria-hidden />
        <span className="min-w-0 truncate">
          {isWorkflow ? t("pm.workflows") : t("navBar.projects")}
        </span>
      </button>
    );
  }
  if (view === "docs") {
    return (
      <button
        type="button"
        data-testid="top-context-capsule"
        onClick={() => goDocHomeInDocsView()}
        className={`${CAPSULE_CN} pointer-events-auto cursor-pointer gap-2 px-3 transition-colors ${interactiveHover}`}
      >
        <FileText className="h-4.5 w-4.5 shrink-0" aria-hidden />
        <span className="min-w-0 truncate">{t("navBar.docs")}</span>
      </button>
    );
  }
  if (view === "extensions" || view === "app") {
    return (
      <button
        type="button"
        data-testid="top-context-capsule"
        onClick={goAppsHome}
        className={`${CAPSULE_CN} pointer-events-auto cursor-pointer gap-2 px-3 transition-colors ${interactiveHover}`}
      >
        <AppWindow className="h-4.5 w-4.5 shrink-0" aria-hidden />
        <span className="min-w-0 truncate">{t("navBar.extensions")}</span>
      </button>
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
      <ChatCapsuleRow>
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
          className={`inline-flex h-full min-w-0 items-center gap-2 rounded-full pl-1 pr-2 transition-colors ${interactiveHover}`}
        >
          {/* The dot is pinned to the FACE, not floated in the text row: it is
              a fact about this bot (a card is waiting for your decision), so it
              belongs to the avatar, and the name row keeps its width — the dot
              used to push `name ● ⌄` apart on every pending count. The ring is
              the pill's own background, which keeps the dot legible on a dark
              avatar. */}
          <span className="relative shrink-0">
            <AgentAvatar
              agentId={selectedAgentId}
              displayName={agentMeta.name}
              avatarUrl={agentMeta.avatar ?? null}
              version={agentMeta.version ?? null}
              builtinAvatarId={agentMeta.builtin_avatar ?? null}
              size={24}
              className="shrink-0"
            />
            {pendingReview > 0 && (
              <span
                aria-hidden
                data-testid="top-capsule-review-dot"
                className="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full border border-nav-surface bg-[var(--color-destructive)]"
              />
            )}
          </span>
          <span className="min-w-0 truncate">{agentMeta.name}</span>
        </button>
      </ChatCapsuleRow>
    );
  }

  // ── A group / DM ──
  // Split into its own component: the member resolution it needs is hook-based
  // (and loads the account directory), so it must not run in the section views
  // above, which return before it.
  if (activeGroupId) {
    return (
      <ChatCapsuleRow>
        <GroupCapsule group={group} sessionId={activeGroupId} />
      </ChatCapsuleRow>
    );
  }

  // Nothing selected — the middle pane is the empty chat. Say so rather than
  // leaving the bar blank.
  return (
    <div data-testid="top-context-capsule" className={`${CAPSULE_CN} gap-2 px-3`}>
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
  const members = useMemo(() => sessionMembers(participants), [participants]);
  const resolved = useResolvedMembers(members);
  const peer = isDm ? resolved.find((m) => m.instance_id !== me) : undefined;
  const label = group?.title || peer?.displayName || sessionId.slice(0, 8);

  return (
    <div data-testid="top-context-capsule" className="inline-flex h-full min-w-0 items-center gap-2 rounded-full pl-1 pr-2">
      {peer ? (
        <MemberAvatar member={peer} size={24} className="shrink-0" />
      ) : (
        <GroupAvatarStack participants={participants} size={24} />
      )}
      <span className="min-w-0 truncate">{label}</span>
    </div>
  );
}
