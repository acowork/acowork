/**
 * useChatWorkspaceEntries — the grid's card list, in the LEFT LIST'S order.
 *
 * Acceptance A1 is "one card per chat in the sidebar, same order", so the grid
 * must not invent an ordering of its own. The sidebar's order is already two
 * facts: agents are grouped per node and emitted nodes-first
 * (`partitionAgentsByNode`, ADR-073 §4), then the group / DM chats below. This
 * hook applies those two facts and nothing else — no separate cache, no copy of
 * a list (design §7.4): every field is read from the stores the sidebar itself
 * reads, so the grid cannot drift from it.
 *
 * The node grouping means the same helpers, not a re-implementation; the only
 * thing skipped is the sidebar's *view* state (collapsed nodes, search text),
 * which is not an ordering rule — the grid always shows every chat, because a
 * card the reader can collapse away would break the one-to-one mapping anyway.
 */
import { useMemo } from "react";
import { useAgentStore } from "../../../stores/agentStore";
import { useProjectGroupStore } from "../../../stores/projectGroupStore";
import { useChatSessionStore } from "../../../stores/chatSessionStore";
import { partitionAgentsByNode } from "../../agent-list/partitionAgentsByNode";

/** One chat the grid draws a card for. */
export interface ChatWorkspaceEntry {
  kind: "agent" | "group";
  /** Agent instance id, or the group / DM chat session id. */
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

export function useChatWorkspaceEntries(): ChatWorkspaceEntry[] {
  const agentsMap = useAgentStore((s) => s.agents);
  const nodes = useAgentStore((s) => s.nodes);
  const groups = useProjectGroupStore((s) => s.groups);
  const dms = useProjectGroupStore((s) => s.dms);
  const byAgent = useChatSessionStore((s) => s.byAgent);

  return useMemo(() => {
    const ordered = partitionAgentsByNode(
      Object.values(agentsMap).map((s) => s.meta),
      nodes,
    ).flatMap((g) => g.agents);

    const agents: ChatWorkspaceEntry[] = ordered.map((a) => {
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

    const chats: ChatWorkspaceEntry[] = [...groups, ...dms].map((g) => ({
      kind: "group",
      id: g.session_id,
      name: g.title || g.session_id,
      chatSessionId: g.session_id,
    }));

    return [...agents, ...chats];
  }, [agentsMap, nodes, groups, dms, byAgent]);
}