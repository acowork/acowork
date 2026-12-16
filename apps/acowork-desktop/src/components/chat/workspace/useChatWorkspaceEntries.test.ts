/**
 * Acceptance A1: the grid's cards are the left list's Chat section, one for
 * one, in that section's order.
 *
 * The first implementation failed exactly here — it drew every installed agent,
 * so the grid showed 13 cards beside a sidebar that listed 8 bots and 1 group.
 * Membership is therefore pinned by the same rule the sidebar uses
 * (`selectChatInbox`), and this file is the check that the two cannot drift:
 * an agent that is neither working, unread nor pinned, and a group or DM
 * nobody wrote to you in, must NOT get a card.
 */
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useChatWorkspaceEntries } from "./useChatWorkspaceEntries";
import { useAgentStore } from "../../../stores/agentStore";
import { useProjectGroupStore } from "../../../stores/projectGroupStore";
import { useChatSessionStore } from "../../../stores/chatSessionStore";
import { useChatStore } from "../../../stores/chatStore";
import { useLayoutStore } from "../../../stores/layoutStore";
import { useAgentInboxStore } from "../../../stores/agentInboxStore";
import { useAuthStore } from "../../../stores/authStore";
import type { AgentInfo, NodeInfo } from "../../../lib/types";

/** The signed-in user: unread counts are keyed by participant id. */
const ME = "u-me";

function agent(id: string, name: string, nodeId: string): AgentInfo {
  return { instance_id: id, agent_id: `pkg.${id}`, name, node_id: nodeId } as AgentInfo;
}

function node(id: string): NodeInfo {
  return { node_id: id, name: id } as NodeInfo;
}

function seedAgents(list: AgentInfo[], nodes: NodeInfo[]) {
  const agents: Record<string, unknown> = {};
  for (const meta of list) {
    agents[meta.instance_id] = { meta, sessions: [], sessionTitle: `${meta.name} session` };
  }
  useAgentStore.setState({ agents: agents as never, nodes });
}

/** A session mid-turn, which is what puts a bot in the Chat section on its own. */
function busyState(agentId: string) {
  const now = Date.now();
  useChatStore.setState({
    agentStates: {
      ...useChatStore.getState().agentStates,
      [agentId]: {
        sessionStates: {
          s1: { sessionStatus: { status: "thinking" }, lastAccessed: now },
        },
        activeSessionId: "s1",
        openSessionIds: ["s1"],
      },
    } as never,
  });
}

describe("useChatWorkspaceEntries", () => {
  it("draws only chats the sidebar lists: working first, then the groups (A1)", () => {
    useAuthStore.setState({ account: { user_id: ME } as never });
    // Installed ≠ listed: only one of these four bots is working.
    seedAgents(
      [agent("a2", "B", "n2"), agent("a1", "A", "n1"), agent("a3", "C", "n2"), agent("a4", "D", "n1")],
      [node("n1"), node("n2")],
    );
    useChatStore.setState({ agentStates: {} as never });
    busyState("a3");
    useProjectGroupStore.setState({
      groups: [
        // Unread is what puts a group in the Chat section — not activity.
        {
          session_id: "g1",
          title: "Project chat",
          last_active_at: Math.floor(Date.now() / 1000),
          unread: { [ME]: 2 },
        },
        // Read and left: it is not part of the Chat section any more.
        { session_id: "g2", title: "Old chat", last_active_at: Math.floor(Date.now() / 1000) - 90000 },
      ] as never,
      // A DM is the same row: unread puts it in too, one card like a group.
      dms: [
        {
          session_id: "d1",
          kind: "user_user",
          title: "",
          last_active_at: Math.floor(Date.now() / 1000),
          unread: { [ME]: 1 },
        },
      ] as never,
    });
    useLayoutStore.setState({ conversationPins: {} });
    useChatSessionStore.setState({ byAgent: {} });

    const { result } = renderHook(() => useChatWorkspaceEntries());
    expect(result.current.map((e) => `${e.kind}:${e.id}`)).toEqual([
      "agent:a3",
      "group:g1",
      "group:d1",
    ]);
    // The session the card shows is the pair's Chat session from the shared
    // store — no second copy of it here.
    expect(result.current[0].chatSessionId).toBeNull();
    act(() => {
      useChatSessionStore.setState({
        byAgent: { a3: { chatSessionId: "chat-a3", resolved: true, mode: "chat" } },
      });
    });
    expect(result.current[0].chatSessionId).toBe("chat-a3");
  });

  it("adds unread bots after the working ones, sidebar order (A1)", () => {
    seedAgents([agent("a1", "A", "n1"), agent("a2", "B", "n1")], [node("n1")]);
    useChatStore.setState({ agentStates: {} as never });
    busyState("a2");
    useLayoutStore.setState({ conversationPins: {} });
    useProjectGroupStore.setState({ groups: [], dms: [] } as never);
    act(() => useAgentInboxStore.setState({ unread: { a1: true } }));

    const { result } = renderHook(() => useChatWorkspaceEntries());
    expect(result.current.map((e) => e.id)).toEqual(["a2", "a1"]);
  });
});

/** `agentInboxStore.set` is the only way in in the app; tests seed it directly. */
async function useAgentInboxUnread(unread: Record<string, true>) {
  const { useAgentInboxStore } = await import("../../../stores/agentInboxStore");
  act(() => useAgentInboxStore.setState({ unread }));
}