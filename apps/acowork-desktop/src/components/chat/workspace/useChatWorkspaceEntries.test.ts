/**
 * Acceptance A1: the grid's cards are the left chat list, one for one, in the
 * same order — agents first (grouped per node, nodes in the Gateway's order,
 * ADR-073 §4) and then the group / DM chats.
 *
 * Ordering is the whole point of this module, so it is pinned here rather than
 * eyeballed in the app: a grid that silently re-sorted chats would read as a
 * different product from the sidebar beside it.
 */
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useChatWorkspaceEntries } from "./useChatWorkspaceEntries";
import { useAgentStore } from "../../../stores/agentStore";
import { useProjectGroupStore } from "../../../stores/projectGroupStore";
import { useChatSessionStore } from "../../../stores/chatSessionStore";
import type { AgentInfo, NodeInfo } from "../../../lib/types";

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

describe("useChatWorkspaceEntries", () => {
  it("lists agents in node order, then the groups and DMs (A1)", () => {
    // The stored order is deliberately NOT the display order: node grouping is
    // what decides, exactly as in the sidebar.
    seedAgents(
      [agent("a2", "B", "n2"), agent("a1", "A", "n1"), agent("a3", "C", "n2")],
      [node("n1"), node("n2")],
    );
    useProjectGroupStore.setState({
      groups: [
        { session_id: "g1", title: "Project chat" },
        { session_id: "g2", title: "Workflow chat" },
      ] as never,
      dms: [{ session_id: "d1", title: "DM" }] as never,
    });
    useChatSessionStore.setState({ byAgent: {} });

    const { result } = renderHook(() => useChatWorkspaceEntries());
    expect(result.current.map((e) => `${e.kind}:${e.id}`)).toEqual([
      "agent:a1",
      "agent:a2",
      "agent:a3",
      "group:g1",
      "group:g2",
      "group:d1",
    ]);
    // The session the card shows is the pair's Chat session from the shared
    // store — no second copy of it here.
    expect(result.current[0].chatSessionId).toBeNull();
    act(() => {
      useChatSessionStore.setState({
        byAgent: { a1: { chatSessionId: "chat-a1", resolved: true, mode: "chat" } },
      });
    });
    expect(result.current[0].chatSessionId).toBe("chat-a1");
  });
});