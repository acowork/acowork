import { describe, expect, it } from "vitest";
import type { PmWorkflowInstanceNode } from "../../../lib/pm-types";
import { fitViewport, nodeBounds } from "./WorkflowRunView";

function node(
  partial: Pick<PmWorkflowInstanceNode, "id" | "x" | "y"> &
    Partial<PmWorkflowInstanceNode>,
): PmWorkflowInstanceNode {
  return {
    template_id: "t",
    title: partial.id,
    description: "",
    type: "task",
    priority: "medium",
    assignee: null,
    approval: "auto",
    ...partial,
  };
}

describe("nodeBounds", () => {
  it("returns null for an empty graph", () => {
    expect(nodeBounds([])).toBeNull();
  });

  it("covers the 220×108 card extents", () => {
    expect(
      nodeBounds([node({ id: "a", x: 10, y: 20 }), node({ id: "b", x: 100, y: 40 })]),
    ).toEqual({ minX: 10, minY: 20, maxX: 320, maxY: 148 });
  });
});

describe("fitViewport", () => {
  it("pads an empty graph", () => {
    expect(fitViewport([], 800, 600)).toEqual({ x: 48, y: 48, scale: 1 });
  });

  it("keeps a single node fully inside the canvas with padding", () => {
    const vp = fitViewport([node({ id: "a", x: 0, y: 0 })], 800, 600);
    // World (0,0)-(220,108) mapped into view — left/top edges stay ≥ 0.
    expect(vp.x).toBeGreaterThanOrEqual(0);
    expect(vp.y).toBeGreaterThanOrEqual(0);
    expect(vp.x + 0 * vp.scale).toBeGreaterThanOrEqual(0);
    expect(vp.x + 220 * vp.scale).toBeLessThanOrEqual(800);
    expect(vp.y + 108 * vp.scale).toBeLessThanOrEqual(600);
  });

  it("does not blow up a two-node graph past 100%", () => {
    // Compact graph in a large canvas used to hit MAX_SCALE (250%) and look
    // gigantic next to the edit canvas (which stays at 1×).
    const nodes = [
      node({ id: "a", x: 40, y: 80 }),
      node({ id: "b", x: 300, y: 80 }),
    ];
    const vp = fitViewport(nodes, 1200, 800);
    expect(vp.scale).toBeLessThanOrEqual(1);
    expect(vp.scale).toBe(1);
  });

  it("centers a left-biased chain so the first card is not clipped", () => {
    const nodes = [
      node({ id: "a", x: 0, y: 80 }),
      node({ id: "b", x: 260, y: 80 }),
      node({ id: "c", x: 520, y: 80 }),
    ];
    const vp = fitViewport(nodes, 900, 500);
    // First card's left edge in screen space must clear the canvas origin.
    expect(vp.x + 0 * vp.scale).toBeGreaterThanOrEqual(0);
    expect(vp.scale).toBeGreaterThan(0);
    expect(vp.scale).toBeLessThanOrEqual(1);
  });
});
