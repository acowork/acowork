/**
 * 审批之后 dashboard 的刷新机制。
 *
 * 审批有三扇门：看板卡片、任务弹窗、dashboard 自己的卡片。三扇门看的
 * 是**同一份**「待我审批」清单（`approvalStore`），所以：
 *
 *   1. 任何一扇门批完之后，dashboard 的审批卡立刻少一张 —— 不用等下一次
 *      取数，也不用切换界面（以前看板批完，dashboard 还挂着同一张卡）。
 *   2. 审批挪动了别的卡（完成 / 提交统计、我的待办、工作流卡的「等你验收」
 *      红点），这些也得跟着重拉 —— 否则界面上留着旧数字。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PmTaskResponse } from "../lib/pm-types";

const apiMocks = vi.hoisted(() => ({
  listPendingReviews: vi.fn(),
  reviewTask: vi.fn(),
  listTasksByStatus: vi.fn(),
  listAssignedTasks: vi.fn(),
  taskStats: vi.fn(),
  containerStats: vi.fn(),
}));

vi.mock("../lib/pm-api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/pm-api")>();
  return {
    ...actual,
    listPendingReviews: apiMocks.listPendingReviews,
    reviewTask: apiMocks.reviewTask,
    listTasksByStatus: apiMocks.listTasksByStatus,
    listAssignedTasks: apiMocks.listAssignedTasks,
    taskStats: apiMocks.taskStats,
    containerStats: apiMocks.containerStats,
  };
});
vi.mock("../lib/doc-api", () => ({
  listRequests: vi.fn(async () => []),
  listLibraries: vi.fn(async () => []),
  getTree: vi.fn(async () => ({ dir_id: "", name: "", path: "", files: [], dirs: [] })),
}));
vi.mock("../lib/tokenStats", () => ({ fetchAgentTokenStats: vi.fn(async () => null) }));
vi.mock("../lib/workingStats", () => ({ fetchAgentWorkingStats: vi.fn(async () => null) }));
vi.mock("../components/common/ToastProvider", () => ({ showToast: () => {} }));

import { useDashboardStore } from "./dashboardStore";
import { usePmApprovalStore } from "./pm/approvalStore";
import { usePmBoardStore } from "./pm/boardStore";
import { PM_TASKS_REVIEWED } from "../lib/pm-events";

const ME = "u-me";

function pendingTask(over: Partial<PmTaskResponse> = {}): PmTaskResponse {
  return {
    id: "t-1",
    project_id: "p-1",
    title: "Waiting for me",
    description: "",
    type: "task",
    status: "submitted",
    review_status: "pending",
    reviewer: ME,
    priority: "normal",
    assignee: null,
    due_at: null,
    depends_on: [],
    attachments: [],
    result: null,
    created_by: "agent-x",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    claimed_at: null,
    submitted_at: null,
    is_blocked: false,
    blocked_by: [],
    depth: 0,
    parent_id: null,
    ...over,
  } as PmTaskResponse;
}

beforeEach(() => {
  vi.clearAllMocks();
  useDashboardStore.getState().reset();
  usePmApprovalStore.getState().clear();
  apiMocks.listPendingReviews.mockResolvedValue([pendingTask()]);
  apiMocks.reviewTask.mockImplementation(async () => {
    // pm-api 的门铃契约：服务端一接受就广播「有人批完了」（见 pm-api.ts）。
    window.dispatchEvent(new Event(PM_TASKS_REVIEWED));
    return pendingTask({ status: "done", review_status: "approved" });
  });
  apiMocks.listTasksByStatus.mockResolvedValue([]);
  apiMocks.listAssignedTasks.mockResolvedValue([]);
  apiMocks.containerStats.mockResolvedValue({ group: "projects", containers: [] });
  apiMocks.taskStats.mockResolvedValue({
    window: "week",
    since: "2026-03-02",
    totals: { done: 0, submitted: 0, rejected: 0, open: 0 },
    buckets: [],
  });
});

describe("dashboard refresh after a review", () => {
  it("drops the card when the review happened on the board, not on the dashboard", async () => {
    await useDashboardStore.getState().loadApprovals(ME, { force: true });
    expect(useDashboardStore.getState().approvals.data?.map((t) => t.id)).toEqual(["t-1"]);

    // The board card is another door to the same review.
    await usePmBoardStore.getState().reviewTask("t-1", true);

    expect(useDashboardStore.getState().approvals.data).toEqual([]);
    expect(usePmApprovalStore.getState().approvals).toEqual([]);
  });

  it("reloads the cards the review moved", async () => {
    await useDashboardStore.getState().loadApprovals(ME, { force: true });
    await useDashboardStore.getState().loadStats(ME, "week", { force: true });
    expect(apiMocks.taskStats).toHaveBeenCalledTimes(1);

    await usePmBoardStore.getState().reviewTask("t-1", true);

    // 完成 / 提交统计、我的待办、正在运行 —— 审批挪动了它们。
    await vi.waitFor(() => expect(apiMocks.taskStats).toHaveBeenCalledTimes(2));
    expect(apiMocks.listAssignedTasks).toHaveBeenCalled();
    expect(apiMocks.listTasksByStatus).toHaveBeenCalled();
  });
});
