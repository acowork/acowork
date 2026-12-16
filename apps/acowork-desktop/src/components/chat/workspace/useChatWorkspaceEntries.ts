/**
 * useChatWorkspaceEntries — the grid's card list: ONE CARD PER CHAT IN THE
 * LEFT LIST'S "CHAT" SECTION, in that section's order.
 *
 * Acceptance A1 is "one card per chat in the sidebar, same order", so the grid
 * must not invent a membership rule of its own. The first version did — it drew
 * every installed agent — and the cards immediately outnumbered the sidebar
 * (13 cards against the 8 bots + 1 group the strip showed). The rule is
 * therefore not restated here: `selectChatInbox` (layoutStore) IS the Chat
 * section's membership, and both surfaces call it, so a change to what the
 * strip shows moves the cards with it. Same for the per-agent busy fact
 * (`agentsMidTurn`, lib/sessionAttention).
 *
 * What the grid deliberately does NOT copy is the sidebar's *view* state
 * (collapsed nodes and bands, the search box): those are how a list is
 * scrolled, not which chats it holds, and a card the reader can fold away
 * would break the one-to-one mapping the design asks for.
 */
import { useEffect, useMemo, useState } from "react";
import { useAgentStore } from "../../../stores/agentStore";
import { dmPeerOf, useProjectGroupStore } from "../../../stores/projectGroupStore";
import { useChatSessionStore, type ChatSessionInfo } from "../../../stores/chatSessionStore";
import { useAuthStore } from "../../../stores/authStore";
import type { DirectoryUser } from "../../../lib/types";
import { useChatStore } from "../../../stores/chatStore";
import { useAgentInboxStore } from "../../../stores/agentInboxStore";
import {
  livePinnedIds,
  selectChatInbox,
  useLayoutStore,
} from "../../../stores/layoutStore";
import { agentsMidTurn } from "../../../lib/sessionAttention";
import { usePmDirectoryUsers } from "../../../views/pm/pmMembers";

/** One chat the grid draws a card for. */
export interface ChatWorkspaceEntry {
  kind: "agent" | "group";
  /** Agent instance id, or the group chat session id. */
  id: string;
  name: string;
  /** Agent role, when the package declared one. */
  role?: string;
  /** Agent liveness (the grid cannot show a stopped agent's session). */
  alive?: boolean;
  /** Agent avatar fields, passed straight to `AgentAvatar`. */
  avatar?: string;
  version?: string;
  builtinAvatar?: string;
  /** The pair's Chat session title, when one is loaded. */
  sessionTitle?: string;
  /** The pair's Chat session id once resolved; null while loading / unreachable. */
  chatSessionId: string | null;
}

/** Cards can leave on their own (a pin or an activity stamp expiring), so the
 *  list needs a clock — same 30s granularity the sidebar uses: the worst case
 *  is a card lingering half a minute. */
const CLOCK_MS = 30_000;

/** A DM has no title — the server never names a two-person session — so the
 *  card is labelled with the peer, the same way the strip resolves its face.
 *  `null` for anything that is not a DM. */
function dmPeerName(
  session: ChatSessionInfo,
  me: string,
  directory: ReadonlyArray<DirectoryUser>,
): string | null {
  if (session.kind !== "user_user") return null;
  const peer = dmPeerOf(session, me);
  const user = peer ? directory.find((u) => u.user_id === peer) : undefined;
  return user?.display_name || user?.username || peer;
}

export function useChatWorkspaceEntries(): ChatWorkspaceEntry[] {
  const agentsMap = useAgentStore((s) => s.agents);
  const sessionStates = useChatStore((s) => s.agentStates);
  const unread = useAgentInboxStore((s) => s.unread);
  const conversationPins = useLayoutStore((s) => s.conversationPins);
  const groups = useProjectGroupStore((s) => s.groups);
  const dms = useProjectGroupStore((s) => s.dms);
  const directory = usePmDirectoryUsers();
  const selfUserId = useAuthStore((s) => s.account?.user_id ?? "");
  const byAgent = useChatSessionStore((s) => s.byAgent);

  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), CLOCK_MS);
    return () => clearInterval(id);
  }, []);

  return useMemo(() => {
    const inbox = selectChatInbox({
      agents: Object.values(agentsMap).map((s) => s.meta),
      // A DM is the same session row as a group — the strip lists both, so
      // the cards must too.
      groups: [...groups, ...dms],
      busyIds: agentsMidTurn(sessionStates),
      unreadIds: unread,
      pinnedAgentIds: livePinnedIds(conversationPins, "agent:", now),
      pinnedGroupIds: livePinnedIds(conversationPins, "group:", now),
      selfUserId,
    });

    const agents: ChatWorkspaceEntry[] = inbox.bots.map((a) => {
      const st = agentsMap[a.instance_id];
      const chat = byAgent[a.instance_id];
      return {
        kind: "agent",
        id: a.instance_id,
        name: a.name,
        role: a.role,
        alive: a.alive,
        avatar: a.avatar,
        version: a.version,
        builtinAvatar: a.builtin_avatar,
        sessionTitle: st?.sessionTitle ?? undefined,
        chatSessionId: chat?.chatSessionId ?? null,
      };
    });

    const chats: ChatWorkspaceEntry[] = inbox.groups.map((g) => ({
      kind: "group",
      id: g.session_id,
      name: g.title || dmPeerName(g, selfUserId, directory) || g.session_id,
      chatSessionId: g.session_id,
    }));

    return [...agents, ...chats];
  }, [agentsMap, sessionStates, unread, conversationPins, groups, dms, directory, selfUserId, byAgent, now]);
}