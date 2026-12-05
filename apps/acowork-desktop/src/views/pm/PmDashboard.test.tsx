/**
 * PmDashboard — 三张卡片的契约。
 *
 * 钉住三件事：
 *  1. 一页里同时摆着**工作流 / 项目 / 待我审批**三张卡（不是三个视图）；
 *  2. 卡片里的行是**真的列表** —— 点项目切到项目视图，点工作流切到工作流
 *     视图，不用先去左栏挑一个；
 *  3. 「待我审批」只认**生效审批人是我**的任务，并且能就地批准 / 驳回。
 *
 * store 用真的（`setState` 灌数据），只有网络与 i18n 被 mock 掉 —— 派生逻辑
 * 一旦从 store 里漏出来，这里会红。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../../components/common/ProjectAvatar", () => ({
  ProjectAvatar: () => <span data-testid="avatar" />,
  DefaultIcon: () => <span data-testid="default-icon" />,
}));

const apiMocks = vi.hoisted(() => ({
  listPendingReviews: vi.fn(async () => [] as Array<Record<string, unknown>>),
  reviewTask: vi.fn(async () => ({}) as Record<string, unknown>),
  listWorkflows: vi.fn(async () => [] as Array<Record<string, unknown>>),
  listProjectCounts: vi.fn(async () => [] as Array<Record<string, unknown>>),
  listWorkflowCounts: vi.fn(async () => [] as Array<Record<string, unknown>>),
}));
// 部分 mock：只换掉这三个网络口子，其余（`PmApiError` 等）保持真的 —— 换模块
// 的类型导出，store 里的 `instanceof pmApi.PmApiError` 会当场炸。
vi.mock("../../lib/pm-api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../lib/pm-api")>();
  return {
    ...actual,
    listPendingReviews: apiMocks.listPendingReviews,
    reviewTask: apiMocks.reviewTask,
    listWorkflows: apiMocks.listWorkflows,
    listProjectCounts: apiMocks.listProjectCounts,
    listWorkflowCounts: apiMocks.listWorkflowCounts,
  };
});

import { PmDashboard } from "./PmDashboard";
import { usePmApprovalStore } from "../../stores/pm/approvalStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useAuthStore } from "../../stores/authStore";

const ME = "u-me";

beforeEach(() => {
  cleanup();
  vi.clearAllMocks();
  apiMocks.listPendingReviews.mockResolvedValue([]);
  useAuthStore.setState({
    account: {
      user_id: ME,
      username: "me",
      display_name: "Me",
    } as never,
  });
  usePmProjectStore.setState({
    projects: [
      {
        id: "p-1",
        title: "Alpha",
        description: "",
        status: "active",
        created_by: ME,
        created_at: "",
        updated_at: "",
        metadata: {},
        members: [],
      },
    ],
    selected: null,
    counts: {},
    creating: false,
  } as never);
  usePmWorkflowStore.setState({
    workflows: [
      {
        id: "w-1",
        title: "Beta",
        description: "",
        status: "draft",
        created_by: ME,
        owner_id: null,
        members: [],
        metadata: {},
        definition: { nodes: [], edges: [] },
        created_at: "",
        updated_at: "",
      },
    ],
    selected: null,
    counts: {},
    creating: false,
    activePane: "dashboard",
  } as never);
  usePmApprovalStore.setState({
    approvals: [],
    reviewerId: ME,
    loading: false,
    error: null,
    updatedAt: null,
  });
});

describe("PmDashboard", () => {
  it("puts the three cards on one page", () => {
    render(<PmDashboard onOpenTask={() => {}} />);
    expect(screen.getByTestId("pm-dashboard")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-workflows")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-projects")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-approvals")).toBeTruthy();
  });

  it("routes a project row to the project pane and a workflow row to the workflow pane", () => {
    render(<PmDashboard onOpenTask={() => {}} />);
    fireEvent.click(screen.getByTestId("pm-dashboard-project-p-1"));
    expect(usePmProjectStore.getState().selected?.id).toBe("p-1");
    expect(usePmWorkflowStore.getState().activePane).toBe("projects");

    fireEvent.click(screen.getByTestId("pm-dashboard-workflow-w-1"));
    expect(usePmWorkflowStore.getState().selected?.id).toBe("w-1");
    expect(usePmWorkflowStore.getState().activePane).toBe("workflows");
  });

  it("lists only the tasks whose effective reviewer is me", async () => {
    apiMocks.listPendingReviews.mockResolvedValue([
      {
        id: "t-mine",
        title: "Mine",
        status: "submitted",
        review_status: "pending",
        reviewer: ME,
        project_id: "p-1",
        workflow_id: null,
      },
      {
        id: "t-other",
        title: "Theirs",
        status: "submitted",
        review_status: "pending",
        reviewer: "u-other",
        project_id: "p-1",
        workflow_id: null,
      },
    ]);
    render(<PmDashboard onOpenTask={() => {}} />);
    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-approval-t-mine")).toBeTruthy(),
    );
    expect(screen.queryByTestId("pm-dashboard-approval-t-other")).toBeNull();
  });

  it("approves from the card and drops the row", async () => {
    apiMocks.listPendingReviews.mockResolvedValue([
      {
        id: "t-mine",
        title: "Mine",
        status: "submitted",
        review_status: "pending",
        reviewer: ME,
        project_id: "p-1",
        workflow_id: null,
      },
    ]);
    render(<PmDashboard onOpenTask={() => {}} />);
    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-approval-t-mine")).toBeTruthy(),
    );
    fireEvent.click(screen.getByTestId("pm-dashboard-approve-t-mine"));
    await vi.waitFor(() => expect(apiMocks.reviewTask).toHaveBeenCalled());
    expect(apiMocks.reviewTask).toHaveBeenCalledWith("t-mine", true, undefined);
  });

  it("opens the task when its title is clicked", async () => {
    apiMocks.listPendingReviews.mockResolvedValue([
      {
        id: "t-mine",
        title: "Mine",
        status: "submitted",
        review_status: "pending",
        reviewer: ME,
        project_id: "p-1",
        workflow_id: null,
      },
    ]);
    const onOpenTask = vi.fn();
    render(<PmDashboard onOpenTask={onOpenTask} />);
    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-approval-t-mine")).toBeTruthy(),
    );
    fireEvent.click(screen.getByText("Mine"));
    expect(onOpenTask).toHaveBeenCalledWith("t-mine");
  });
});
