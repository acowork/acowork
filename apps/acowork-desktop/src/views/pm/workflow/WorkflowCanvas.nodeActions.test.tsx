/**
 * WorkflowCanvas — node actions: the palette row carries edit + delete, and a
 * canvas node's right-click menu deletes it (same `removeNode` path as the
 * keyboard Delete key).
 *
 * Leaf stores are stubbed (no network, no agent directory) so the assertion is
 * about the wiring, not the visuals.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { PmNodeTemplate, PmWorkflow } from "../../../lib/pm-types";

const mocks = vi.hoisted(() => ({
  listNodeTemplates: vi.fn(),
  deleteNodeTemplate: vi.fn(async () => {}),
  putWorkflowDefinition: vi.fn(async (_id: string, d: unknown) => d),
}));

vi.mock("../../../lib/pm-api", () => ({
  listNodeTemplates: mocks.listNodeTemplates,
  createNodeTemplate: vi.fn(),
  updateNodeTemplate: vi.fn(),
  deleteNodeTemplate: mocks.deleteNodeTemplate,
  putWorkflowDefinition: mocks.putWorkflowDefinition,
}));

vi.mock("../../../stores/pm/workflowStore", () => ({
  usePmWorkflowStore: { setState: vi.fn() },
}));

vi.mock("../../../components/common/ToastProvider", () => ({
  showToast: vi.fn(),
}));

vi.mock("../pmMembers", () => ({
  MemberAvatar: () => null,
  // Only "Release" resolves; anything else stays unresolved so the palette can
  // be asserted on both branches.
  useResolvedMembers: () => [
    {
      instance_id: "bot-1",
      kind: "agent",
      displayName: "Release",
      avatarUrl: null,
      builtinAvatarId: null,
      unresolved: false,
    },
  ],
}));

const { WorkflowCanvas } = await import("./WorkflowCanvas");

const TEMPLATE_Id = "tpl-1";
const NODE_ID = "n-1";

const template: PmNodeTemplate = {
  id: TEMPLATE_Id,
  title: "模板 A",
  description: "",
  type: "task",
  priority: "normal",
  default_assignee: "bot-1",
  approval: "auto",
  created_by: "u-1",
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

/** 无默认指派人 → 第二行回落到「自动审批」。 */
const templateUnassigned: PmNodeTemplate = {
  ...template,
  id: "tpl-2",
  title: "模板 B",
  default_assignee: null,
};

const workflow = {
  id: "w-1",
  title: "工作流",
  description: "",
  status: "active",
  created_by: "u-1",
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  metadata: {},
  members: [],
  definition: {
    nodes: [
      {
        id: NODE_ID,
        template_id: TEMPLATE_Id,
        x: 0,
        y: 0,
        title: "画布节点 A",
        description: "",
        type: "task",
        priority: "normal",
        assignee: null,
        approval: "auto",
      },
    ],
    edges: [],
  },
} as unknown as PmWorkflow;

beforeEach(() => {
  mocks.listNodeTemplates.mockResolvedValue([template, templateUnassigned]);
  mocks.deleteNodeTemplate.mockClear();
});

describe("WorkflowCanvas node actions", () => {
  it("offers edit + delete on the palette row and deletes a canvas node from its context menu", async () => {
    render(<WorkflowCanvas workflow={workflow} />);

    // Palette row: both icon buttons, no text-only affordance.
    expect(await screen.findAllByTitle("编辑模板")).toHaveLength(2);
    expect(screen.getAllByTitle("删除模板")).toHaveLength(2);

    // 第二行与画布节点同义：有指派人显示指派人，否则「自动审批」。
    expect(screen.getByText("Release")).toBeTruthy();
    expect(screen.getByText("自动审批")).toBeTruthy();

    // Right-click a canvas node → 删除 exists and removes card + edges.
    fireEvent.contextMenu(screen.getByText("画布节点 A"));
    fireEvent.click(await screen.findByText("删除"));
    await waitFor(() => expect(screen.queryByText("画布节点 A")).toBeNull());
  });

  it("deletes a shared template only after the confirm is accepted", async () => {
    render(<WorkflowCanvas workflow={workflow} />);
    fireEvent.click((await screen.findAllByTitle("删除模板"))[0]);
    expect(mocks.deleteNodeTemplate).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByText("删除", { selector: "button" }));
    await waitFor(() => expect(mocks.deleteNodeTemplate).toHaveBeenCalledWith(TEMPLATE_Id));
  });
});