/**
 * RunNodeCard — assignee row + View Run gating (no button while 「未开始」).
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { PmWorkflow, PmWorkflowInstanceNode } from "../../../lib/pm-types";

const h = vi.hoisted(() => ({
  openTaskExecSession: vi.fn(async () => "ok" as const),
  showToast: vi.fn(),
  review: vi.fn(async () => true),
}));

vi.mock("../../../lib/pmTaskExecSession", () => ({
  canViewExecSession: (status: string) =>
    status === "in_progress" || status === "submitted" || status === "done",
  openTaskExecSession: h.openTaskExecSession,
}));

vi.mock("../../../stores/dashboardStore", () => ({
  useDashboardStore: {
    getState: () => ({
      review: h.review,
    }),
  },
}));

vi.mock("../RejectDialog", () => ({
  RejectDialog: () => null,
}));

vi.mock("../../../components/common/ToastProvider", () => ({
  showToast: h.showToast,
}));

vi.mock("../../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("../pmMembers", () => ({
  useResolvedMembers: () => [
    {
      instance_id: "agent-1",
      kind: "agent",
      displayName: "Release",
      avatarUrl: null,
      builtinAvatarId: null,
      unresolved: false,
    },
  ],
  MemberAvatar: ({ member }: { member: { displayName: string | null } }) => (
    <span data-testid="member-avatar">{member.displayName}</span>
  ),
}));

vi.mock("../../../lib/pm-api", () => ({
  listWorkflowRuns: vi.fn(async () => []),
  getWorkflowRun: vi.fn(async () => null),
  spawnWorkflowRun: vi.fn(),
  cancelWorkflowRun: vi.fn(),
}));

import { runTaskChip, WorkflowRunView } from "./WorkflowRunView";

const node = (partial: Partial<PmWorkflowInstanceNode> & Pick<PmWorkflowInstanceNode, "id">): PmWorkflowInstanceNode => ({
  x: 0,
  y: 0,
  title: partial.title ?? partial.id,
  description: "",
  type: "task",
  priority: "normal",
  assignee: "agent-1",
  approval: "human",
  ...partial,
});

function workflowFixture(): PmWorkflow {
  return {
    id: "w-run",
    title: "Run probe",
    description: "",
    status: "active",
    created_by: "human",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    metadata: {},
    members: [{ instance_id: "agent-1", kind: "agent", added_at: "2026-01-01T00:00:00Z" }],
    definition: {
      nodes: [node({ id: "n-1", title: "改动检测", x: 40, y: 40 })],
      edges: [],
    },
  };
}

beforeEach(() => {
  vi.clearAllMocks();
});

describe("WorkflowRunView node card", () => {
  it("shows 未开始 and no View Run when there is no run task yet", async () => {
    const { listWorkflowRuns } = await import("../../../lib/pm-api");
    vi.mocked(listWorkflowRuns).mockResolvedValue([]);

    render(<WorkflowRunView workflow={workflowFixture()} />);

    await waitFor(() => {
      expect(screen.getByText("未开始")).toBeTruthy();
    });
    expect(screen.getByTestId("member-avatar").textContent).toBe("Release");
    expect(screen.queryByRole("button", { name: /pm\.review\.openExec/ })).toBeNull();
  });

  it("shows View Run for in_progress tasks and jumps via workflow id", async () => {
    const pmApi = await import("../../../lib/pm-api");
    vi.mocked(pmApi.listWorkflowRuns).mockResolvedValue([
      {
        id: "wr-1",
        workflow_id: "w-run",
        status: "running",
        scheduled_for: "2026-01-01T00:00:00Z",
        definition_snapshot: workflowFixture().definition,
        node_task_map: { "n-1": "t-1" },
        created_at: "2026-01-01T00:00:00Z",
      },
    ]);
    vi.mocked(pmApi.getWorkflowRun).mockResolvedValue({
      id: "wr-1",
      workflow_id: "w-run",
      status: "running",
      scheduled_for: "2026-01-01T00:00:00Z",
      definition_snapshot: workflowFixture().definition,
      node_task_map: { "n-1": "t-1" },
      created_at: "2026-01-01T00:00:00Z",
      tasks: [
        {
          node_id: "n-1",
          task_id: "t-1",
          title: "改动检测",
          status: "in_progress",
          assignee: "agent-1",
        },
      ],
    });

    render(<WorkflowRunView workflow={workflowFixture()} />);

    const btn = await screen.findByRole("button", { name: /pm\.review\.openExec/ });
    fireEvent.click(btn);
    await waitFor(() => {
      expect(h.openTaskExecSession).toHaveBeenCalledWith("w-run", "t-1");
    });
  });

  it("shows approve on submitted human nodes and reviews in place", async () => {
    const pmApi = await import("../../../lib/pm-api");
    vi.mocked(pmApi.listWorkflowRuns).mockResolvedValue([
      {
        id: "wr-2",
        workflow_id: "w-run",
        status: "running",
        scheduled_for: "2026-01-01T00:00:00Z",
        definition_snapshot: workflowFixture().definition,
        node_task_map: { "n-1": "t-2" },
        created_at: "2026-01-01T00:00:00Z",
      },
    ]);
    vi.mocked(pmApi.getWorkflowRun).mockResolvedValue({
      id: "wr-2",
      workflow_id: "w-run",
      status: "running",
      scheduled_for: "2026-01-01T00:00:00Z",
      definition_snapshot: workflowFixture().definition,
      node_task_map: { "n-1": "t-2" },
      created_at: "2026-01-01T00:00:00Z",
      tasks: [
        {
          node_id: "n-1",
          task_id: "t-2",
          title: "改动检测",
          status: "submitted",
          assignee: "agent-1",
        },
      ],
    });

    render(<WorkflowRunView workflow={workflowFixture()} />);
    const approve = await screen.findByTestId("workflow-run-approve-t-2");
    fireEvent.click(approve);
    await waitFor(() => {
      expect(h.review).toHaveBeenCalledWith("t-2", true, undefined);
    });
    expect(screen.getByText("待审")).toBeTruthy();
  });

  it("shows 完成 not 待审 for submitted auto-approval nodes", async () => {
    const pmApi = await import("../../../lib/pm-api");
    const wf = workflowFixture();
    wf.definition = {
      ...wf.definition,
      nodes: [node({ id: "n-auto", title: "Hub 合并", approval: "auto" })],
    };
    vi.mocked(pmApi.listWorkflowRuns).mockResolvedValue([
      {
        id: "wr-3",
        workflow_id: "w-run",
        status: "running",
        scheduled_for: "2026-01-01T00:00:00Z",
        definition_snapshot: wf.definition,
        node_task_map: { "n-auto": "t-3" },
        created_at: "2026-01-01T00:00:00Z",
      },
    ]);
    vi.mocked(pmApi.getWorkflowRun).mockResolvedValue({
      id: "wr-3",
      workflow_id: "w-run",
      status: "running",
      scheduled_for: "2026-01-01T00:00:00Z",
      definition_snapshot: wf.definition,
      node_task_map: { "n-auto": "t-3" },
      created_at: "2026-01-01T00:00:00Z",
      tasks: [
        {
          node_id: "n-auto",
          task_id: "t-3",
          title: "Hub 合并",
          status: "submitted",
          assignee: "agent-1",
        },
      ],
    });

    render(<WorkflowRunView workflow={wf} />);
    expect(await screen.findByText("完成")).toBeTruthy();
    expect(screen.queryByText("待审")).toBeNull();
    expect(screen.queryByTestId("workflow-run-approve-t-3")).toBeNull();
  });
});

describe("runTaskChip", () => {
  it("maps submitted+human to 待审 and submitted+auto to 完成", () => {
    expect(runTaskChip("submitted", "human").label).toBe("待审");
    expect(runTaskChip("submitted", "auto").label).toBe("完成");
    expect(runTaskChip("done", "auto").label).toBe("完成");
    expect(runTaskChip("in_progress", "auto").label).toBe("进行中");
  });
});
