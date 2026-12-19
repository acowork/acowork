/**
 * 工作流群的右侧 Workflows 页列的是「正在执行的那一轮」的节点任务：跑了才
 * 有行，没跑是空态；点一行打开它的任务弹框。
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";

const mocks = vi.hoisted(() => ({ containerId: "w-1" as string | null }));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../../stores/projectGroupStore", () => ({
  useActiveGroupProjectId: () => mocks.containerId,
  isWorkflowGroupId: (id?: string | null) => !!id?.startsWith("w-"),
}));
vi.mock("../layout/usePendingReviewCount", () => ({ usePendingReviewCount: () => 0 }));
vi.mock("../../views/pm/TaskEditDialog", () => ({ TaskEditDialog: () => <div>task-dialog</div> }));
vi.mock("../../lib/pm-api", () => ({
  listWorkflowRuns: vi.fn(),
  getWorkflowRun: vi.fn(),
}));

import * as pmApi from "../../lib/pm-api";
import { usePmTaskDetailStore } from "../../stores/pm/taskDetailStore";
import { GroupWorkflowPanel } from "./GroupWorkflowPanel";

const run = (status: string) => ({
  id: "r-1",
  workflow_id: "w-1",
  status,
  definition_snapshot: {
    nodes: [{ id: "n-1", title: "Draft", x: 0, y: 0, type: "task", approval: "human" }],
    edges: [],
  },
});

const openTask = vi.fn();

beforeEach(() => {
  cleanup();
  mocks.containerId = "w-1";
  openTask.mockClear();
  usePmTaskDetailStore.setState({ frames: [], rows: {}, loading: false, openTask } as never);
  vi.mocked(pmApi.listWorkflowRuns).mockResolvedValue([run("running")] as never);
  vi.mocked(pmApi.getWorkflowRun).mockResolvedValue({
    ...run("running"),
    tasks: [
      { node_id: "n-1", task_id: "t-1", title: "Draft the plan", status: "submitted" },
    ],
  } as never);
});

afterEach(cleanup);

describe("GroupWorkflowPanel", () => {
  it("lists the running run's node tasks and opens one on click", async () => {
    render(<GroupWorkflowPanel width={320} overlay />);

    expect(await screen.findByText("Draft the plan")).toBeTruthy();
    // A human-gated submitted node is still 待审.
    expect(screen.getByText("待审")).toBeTruthy();

    fireEvent.click(screen.getByText("Draft the plan"));
    expect(openTask).toHaveBeenCalledWith("t-1");
  });

  it("says so when the workflow is not running", async () => {
    vi.mocked(pmApi.listWorkflowRuns).mockResolvedValue([run("succeeded")] as never);
    render(<GroupWorkflowPanel width={320} overlay />);

    expect(await screen.findByText("pm.workflowGroupNoRun")).toBeTruthy();
  });
});
