/**
 * Selection rules for Workflows home: load must not auto-pick [0], and
 * deleting the focused workflow returns to null (home).
 */

import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  listWorkflows: vi.fn(),
  listWorkflowCounts: vi.fn(),
  deleteWorkflow: vi.fn(),
}));

vi.mock("../../lib/pm-api", () => ({
  PmApiError: class PmApiError extends Error {
    status = 500;
  },
  listWorkflows: () => mocks.listWorkflows(),
  listWorkflowCounts: () => mocks.listWorkflowCounts(),
  deleteWorkflow: (wid: string) => mocks.deleteWorkflow(wid),
}));
vi.mock("../../lib/logger", () => ({
  log: { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
}));

const { usePmWorkflowStore } = await import("./workflowStore");

function workflow(id: string, title = id) {
  return {
    id,
    title,
    description: "",
    status: "draft" as const,
    created_by: "u1",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    metadata: {},
    members: [],
    definition: { nodes: [], edges: [] },
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.listWorkflowCounts.mockResolvedValue([]);
  mocks.deleteWorkflow.mockResolvedValue(undefined);
  usePmWorkflowStore.setState({
    workflows: [],
    selected: null,
    loading: false,
    error: null,
    errorStatus: null,
    updatedAt: null,
    counts: {},
  });
});

describe("workflowStore selection for home", () => {
  it("load with null selection stays on home (does not pick first)", async () => {
    mocks.listWorkflows.mockResolvedValue([workflow("w-1"), workflow("w-2")]);
    await usePmWorkflowStore.getState().loadWorkflows();
    expect(usePmWorkflowStore.getState().workflows).toHaveLength(2);
    expect(usePmWorkflowStore.getState().selected).toBeNull();
  });

  it("delete selected returns to home (null), not the next first", async () => {
    usePmWorkflowStore.setState({
      workflows: [workflow("w-1"), workflow("w-2")],
      selected: workflow("w-1"),
    });
    const ok = await usePmWorkflowStore.getState().deleteWorkflow("w-1");
    expect(ok).toBe(true);
    expect(usePmWorkflowStore.getState().workflows.map((w) => w.id)).toEqual(["w-2"]);
    expect(usePmWorkflowStore.getState().selected).toBeNull();
  });
});
