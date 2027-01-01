import { describe, expect, it } from "vitest";
import {
  chooseForestColumns,
  layoutFlowTrees,
  ROOT_H,
  V_GAP,
  LEAF_H,
  ROW_GAP,
  PAD,
} from "./layoutFlowTrees";
import type { FlowTree } from "./flowTypes";
import type { ChatWorkspaceEntry } from "./useChatWorkspaceEntries";

const entry: ChatWorkspaceEntry = {
  kind: "agent",
  id: "a1",
  name: "Coder",
  role: "Engineer",
  chatSessionId: "c1",
};

function agentTree(id: string, withKids = false): FlowTree {
  const baseEntry = { ...entry, id, name: id, chatSessionId: withKids ? `c-${id}` : null };
  const nodes: FlowTree["nodes"] = [
    {
      id: `agent:${id}`,
      kind: "agent",
      parentId: null,
      title: id,
      subtitle: "Engineer",
      entry: baseEntry,
      agentId: id,
    },
  ];
  if (withKids) {
    nodes.push(
      {
        id: `chat:${id}:c`,
        kind: "chat",
        parentId: `agent:${id}`,
        title: "Chat session",
        entry: baseEntry,
        sessionId: `c-${id}`,
      },
      {
        id: `exec:${id}:e1`,
        kind: "exec",
        parentId: `agent:${id}`,
        title: "Fix auth",
        entry: baseEntry,
        sessionId: `e-${id}`,
      },
    );
  }
  return { rootId: `agent:${id}`, nodes };
}

describe("chooseForestColumns", () => {
  it("grows toward a near-square grid instead of one endless row", () => {
    expect(chooseForestColumns(1)).toBe(1);
    expect(chooseForestColumns(4)).toBe(2);
    expect(chooseForestColumns(9)).toBe(4);
    expect(chooseForestColumns(16)).toBe(5);
    expect(chooseForestColumns(36)).toBe(6);
  });
});

describe("layoutFlowTrees", () => {
  it("hangs children below the root with a vertical gap", () => {
    const { nodes } = layoutFlowTrees([agentTree("a1", true)]);
    const root = nodes.find((n) => n.id === "agent:a1")!;
    const chat = nodes.find((n) => n.id === "chat:a1:c")!;
    const exec = nodes.find((n) => n.id === "exec:a1:e1")!;
    expect(chat.y).toBe(root.y + ROOT_H + V_GAP);
    expect(exec.y).toBe(chat.y);
    expect(exec.h).toBe(LEAF_H);
    expect(chat.x).not.toBe(exec.x);
  });

  it("packs a few trees on one row left to right", () => {
    const { nodes } = layoutFlowTrees([agentTree("a1"), agentTree("a2")]);
    const a1 = nodes.find((n) => n.id === "agent:a1")!;
    const a2 = nodes.find((n) => n.id === "agent:a2")!;
    expect(a2.x).toBeGreaterThan(a1.x + a1.w);
    expect(a2.y).toBe(a1.y);
  });

  it("wraps many trees onto a second row", () => {
    const forest = Array.from({ length: 12 }, (_, i) => agentTree(`b${i}`));
    const { nodes, columns } = layoutFlowTrees(forest, { viewportWidth: 1100 });
    expect(columns).toBeGreaterThanOrEqual(3);

    const roots = nodes.filter((n) => n.kind === "agent");
    const firstRowY = Math.min(...roots.map((r) => r.y));
    const rowYs = [...new Set(roots.map((r) => r.y))].sort((a, b) => a - b);
    expect(rowYs.length).toBeGreaterThan(1);
    expect(rowYs[0]).toBe(firstRowY);
    expect(rowYs[1]).toBeGreaterThanOrEqual(firstRowY + ROOT_H + ROW_GAP - PAD);
  });

  it("uses vertical space so height grows with wrap, not only width", () => {
    const forest = Array.from({ length: 16 }, (_, i) => agentTree(`c${i}`));
    const singleRow = layoutFlowTrees(forest, { viewportWidth: 80_000 });
    const wrapped = layoutFlowTrees(forest, { viewportWidth: 1000 });
    expect(wrapped.height).toBeGreaterThan(singleRow.height);
    expect(wrapped.width).toBeLessThan(singleRow.width);
  });
});
