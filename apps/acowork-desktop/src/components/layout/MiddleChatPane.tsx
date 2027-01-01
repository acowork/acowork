import { useEffect, useRef } from "react";
import { AgentPage } from "../chat/AgentPage";
import { GroupChatPanel } from "../chat/GroupChatPanel";
import { EmptyChatPane } from "../chat/EmptyChatPane";
import { ChatWorkspaceGrid } from "../chat/workspace/ChatWorkspaceGrid";
import { useChatWorkspaceEntries } from "../chat/workspace/useChatWorkspaceEntries";
import type { ChatFlowOpenTarget } from "../chat/workspace/flowTypes";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { cn } from "../../lib/utils";
import { useAgentStore } from "../../stores/agentStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { useChatSessionStore } from "../../stores/chatSessionStore";
import { useChatStore } from "../../stores/chatStore";

/**
 * The GRID's field. Same shell `AgentPage` / `GroupChatPanel` wear — different
 * plane, and that is the whole change.
 *
 * A card's two greys are `right-panel` (its title / composer bands) and
 * `chat-body` (its message body), and the grid used to paint its field with
 * the second one: the field and the message body were the same token, so the
 * only thing separating a card from the background was its bands. In the
 * default pack that worked by 4 lightness points (`chat-body` 99% vs
 * `right-panel` 95%); in the coloured packs the two sit 2 points apart
 * (`chat-body` 95% vs `right-panel` 93%), so the bands and the field fused
 * into one grey wall — reported as "the non-default themes have no contrast,
 * the default is barely passable".
 *
 * The flow capsules wear `cardSurface` (`bg-card-face` + `.card-lift`) — the
 * same raised face as workflow nodes — so the field must sit UNDER that face,
 * not above it. `panel-inset` (100%) put a darker card on a brighter plane and
 * the lift read as a hole; `page-bg` is the workflow / dashboard reading
 * (grey field, white card). The fullscreen chat surfaces keep `bg-chat-body`.
 */
const GRID_SHELL_CN = cn(CAPSULE_PANE_CN, "min-w-[338px] flex-1 bg-page-bg");

/**
 * The middle pane's view selection for `AppLayout`: an agent session page, an
 * open group / DM transcript, the empty state — or the multi-chat GRID that
 * mirrors the left list (design §2/§3).
 *
 * The `key` on the two fullscreen panes is the point of this component, not a
 * detail. Both panes own per-view scroll state — each holds a `FollowController`
 * (`useStickToBottom`) and the `useVirtualizer` inside `VirtualRowList`, whose
 * baselines are the scroll offset, the armed jump anchor and the measured row
 * heights. Rendering either one for a DIFFERENT view without a key reuses the
 * instance and applies the previous view's geometry to the new one: an agent
 * switch then parked its transcript mid-list or at the top while a fresh mount
 * (agent startup) always positioned correctly. It is the same rule `ChatPanel`
 * states for its own list — `key={currentScrollKey}` — and the reason
 * `AgentPage` keys `AgentChatView` by chat session.
 *
 * The grid state is layout state (`layoutStore.chatGridOpen`), not pane-local:
 * it is a way of looking at the pane rather than a fact about a chat, but it
 * also decides how much room the pane has — the side panel is one SESSION's
 * workbench and the grid is all of them, so `AppLayout` folds the right panel
 * away while the grid is open. Which session each card
 * shows is the pair's Chat session straight from `chatSessionStore` — the same
 * one the fullscreen surface shows, so "minimise" and "restore" never have to
 * carry a session anywhere (design §7.4: no second cache).
 *
 * Its own module, rather than an inline ternary in `AppLayout`, so this
 * identity rule stays reviewable and testable without mounting the whole shell.
 */
export function MiddleChatPane({
  /** The selected agent, or null when a group / DM owns the pane. */
  agentId,
  /** The active group or DM session id, or null. */
  groupId,
}: {
  agentId: string | null;
  groupId: string | null;
}) {
  const entries = useChatWorkspaceEntries();
  const grid = useLayoutStore((s) => s.chatGridOpen);
  const setGrid = useLayoutStore((s) => s.setChatGridOpen);

  // A selection change that did NOT come from this pane (a sidebar click, the
  // palette, a deep link) always means "show me that chat full screen". The
  // grid's own card clicks clear the flag directly, so this only fires on the
  // outside paths.
  const selectionRef = useRef(`${agentId ?? ""}|${groupId ?? ""}`);
  useEffect(() => {
    const next = `${agentId ?? ""}|${groupId ?? ""}`;
    if (next === selectionRef.current) return;
    selectionRef.current = next;
    setGrid(false);
  }, [agentId, groupId]);

  if (grid) {
    return (
      <div className={GRID_SHELL_CN}>
        <ChatWorkspaceGrid
          entries={entries}
          onOpen={(target: ChatFlowOpenTarget) => {
            const { entry, focus } = target;
            if (entry.kind === "agent") {
              useAgentStore.getState().selectAgent(entry.id);
              if (focus?.kind === "chat") {
                useChatSessionStore.getState().setMode(entry.id, "chat");
              } else if (focus?.kind === "exec" && focus.sessionId) {
                useChatSessionStore.getState().setMode(entry.id, "exec");
                void useChatStore.getState().openSession(entry.id, focus.sessionId);
              }
            } else if (focus?.kind === "member" && focus.agentId) {
              // Member capsule under a group = that bot's own 1:1 page.
              useProjectGroupStore.getState().clearSelection();
              useAgentStore.getState().selectAgent(focus.agentId);
              useChatSessionStore.getState().setMode(focus.agentId, "chat");
            } else {
              // Group root / group Chat leaf / group Exec → stay on the group
              // surface. Chat leaf opens the existing Source capsule
              // (ChildSessionView), not the bot's 1:1 pair chat.
              useProjectGroupStore.getState().selectGroup(entry.id);
              useAgentStore.getState().selectAgent(null);
              if (
                focus?.kind === "chat" &&
                focus.agentId &&
                focus.sessionId
              ) {
                useChatSessionStore.getState().openGroupChatSource({
                  groupId: entry.id,
                  agentId: focus.agentId,
                  sessionId: focus.sessionId,
                  seq: focus.citeSeq ?? -1,
                });
              } else if (
                focus?.kind === "exec" &&
                focus.agentId &&
                focus.sessionId
              ) {
                useChatSessionStore.getState().openGroupExecTab(entry.id, {
                  agentId: focus.agentId,
                  sessionId: focus.sessionId,
                });
              }
            }
            setGrid(false);
          }}
        />
      </div>
    );
  }

  if (agentId) {
    return <AgentPage key={agentId} />;
  }
  if (groupId) {
    return <GroupChatPanel key={groupId} />;
  }
  return <EmptyChatPane />;
}