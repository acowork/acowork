/**
 * PmSidebar — 两条 banner（项目 / 工作流）+ 底部 `+` 菜单。
 *
 * 这张卡钉住的是**这次改动的契约**：
 *
 *  1. 两条 banner 默认都展开（折叠是用户的动作，不是默认态）；
 *  2. 点击 banner 折叠 / 展开它自己那一组，`aria-expanded` 跟着翻转；
 *  3. 底部 `+` 弹出的是**一个**菜单，里面两项：创建项目 / 创建工作流
 *     —— 不再是「项目 tab 下只有新建项目、工作流 tab 下只有新建工作流」
 *     两套分裂的入口（entry unification，与 chat 的 `+` 菜单同一件事）；
 *  4. 点哪一组的行，右 pane 就跟到哪一组（`activePane`）。
 *
 * 为什么用真实渲染而不是 source scan：这里断言的东西全在 DOM 上
 * （`aria-expanded` / 菜单项 / 选中态），jsdom 都观察得到；store 全部
 * mock 掉（无网络、无 i18n）。
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

const mocks = vi.hoisted(() => ({
  projects: [] as Array<Record<string, unknown>>,
  workflows: [] as Array<Record<string, unknown>>,
  selectedProject: null as Record<string, unknown> | null,
  selectedWorkflow: null as Record<string, unknown> | null,
  projectCounts: {} as Record<string, { total: number; submitted: number }>,
  workflowCounts: {} as Record<string, { total: number; submitted: number }>,
  activePane: "projects" as "projects" | "workflows" | "dashboard",
  loadingWorkflows: false,
  workflowError: null as string | null,
  setActivePane: vi.fn<(p: "projects" | "workflows" | "dashboard") => void>(),
  selectProject: vi.fn(),
  selectWorkflow: vi.fn(),
  deleteProject: vi.fn(async () => true),
  deleteWorkflow: vi.fn(async () => true),
  openProjectCreate: vi.fn(),
  closeProjectCreate: vi.fn(),
  openWorkflowCreate: vi.fn(),
  closeWorkflowCreate: vi.fn(),
  loadWorkflows: vi.fn(async () => {}),
  approvals: [] as Array<Record<string, unknown>>,
  loadApprovals: vi.fn(async () => {}),
  healthy: true,
  showToast: vi.fn(),
  selfAccount: { user_id: "u-1", username: "me", display_name: "Me" },
}));

vi.mock("../../stores/pm/projectStore", () => ({
  usePmProjectStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      projects: mocks.projects,
      selected: mocks.selectedProject,
      counts: mocks.projectCounts,
      loading: false,
      selectProject: mocks.selectProject,
      deleteProject: mocks.deleteProject,
      creating: false,
      openCreate: mocks.openProjectCreate,
      closeCreate: mocks.closeProjectCreate,
    }),
}));

vi.mock("../../stores/pm/workflowStore", () => ({
  usePmWorkflowStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      workflows: mocks.workflows,
      selected: mocks.selectedWorkflow,
      counts: mocks.workflowCounts,
      loading: mocks.loadingWorkflows,
      error: mocks.workflowError,
      selectWorkflow: mocks.selectWorkflow,
      deleteWorkflow: mocks.deleteWorkflow,
      creating: false,
      openCreate: mocks.openWorkflowCreate,
      closeCreate: mocks.closeWorkflowCreate,
      loadWorkflows: mocks.loadWorkflows,
      activePane: mocks.activePane,
      setActivePane: mocks.setActivePane,
    }),
}));

vi.mock("../../stores/pm/healthStore", () => ({
  usePmHealthStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ healthy: mocks.healthy }),
}));

vi.mock("../../stores/pm/approvalStore", () => ({
  usePmApprovalStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      approvals: mocks.approvals,
      load: mocks.loadApprovals,
    }),
}));

vi.mock("./pmMembers", () => ({
  useSelfAccount: () => mocks.selfAccount,
}));

vi.mock("../../components/common/ToastProvider", () => ({
  showToast: mocks.showToast,
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { PmSidebar } from "./PmSidebar";

const PROJECT = {
  id: "p-1",
  title: "Alpha",
  description: "first project",
  created_by: "u-1",
  owner_id: null,
  members: [],
  metadata: {},
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

const WORKFLOW = {
  id: "w-1",
  title: "Beta",
  description: "first workflow",
  status: "draft",
  created_by: "u-1",
  owner_id: null,
  members: [],
  metadata: {},
  definition: { nodes: [], edges: [] },
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

beforeEach(() => {
  vi.clearAllMocks();
  mocks.projects = [PROJECT];
  mocks.workflows = [WORKFLOW];
  mocks.selectedProject = null;
  mocks.selectedWorkflow = null;
  mocks.projectCounts = {};
  mocks.workflowCounts = {};
  mocks.activePane = "projects";
  mocks.loadingWorkflows = false;
  mocks.workflowError = null;
  mocks.approvals = [];
  mocks.healthy = true;
});

describe("PmSidebar — two banners", () => {
  it("renders both banners expanded by default", () => {
    render(<PmSidebar />);
    expect(
      screen.getByTestId("pm-project-banner").getAttribute("aria-expanded"),
    ).toBe("true");
    expect(
      screen.getByTestId("pm-workflow-banner").getAttribute("aria-expanded"),
    ).toBe("true");
    // Both groups' rows are on screen at the same time — that is the whole
    // point of the change: no tab left to switch.
    expect(screen.getByTestId("pm-project-row-p-1")).toBeTruthy();
    expect(screen.getByTestId("pm-workflow-row-w-1")).toBeTruthy();
  });

  it("collapses and expands one group without touching the other", () => {
    render(<PmSidebar />);
    fireEvent.click(screen.getByTestId("pm-project-banner"));
    expect(
      screen.getByTestId("pm-project-banner").getAttribute("aria-expanded"),
    ).toBe("false");
    // The project row is gone; the workflow row is not.
    expect(screen.queryByTestId("pm-project-row-p-1")).toBeNull();
    expect(screen.getByTestId("pm-workflow-row-w-1")).toBeTruthy();
    expect(
      screen.getByTestId("pm-workflow-banner").getAttribute("aria-expanded"),
    ).toBe("true");

    fireEvent.click(screen.getByTestId("pm-project-banner"));
    expect(screen.getByTestId("pm-project-row-p-1")).toBeTruthy();
  });

  it("我的待办 is one row now: it opens the dashboard and expands nothing", () => {
    render(<PmSidebar />);
    // 「我的待办」不再是分流器：没有子行可展开，所以没有 chevron、没有
    // `aria-expanded` —— 那两个属性在说一件不成立的话。
    expect(screen.queryByTestId("pm-todo-banner")).toBeNull();
    expect(screen.queryByTestId("pm-todo-row-todoProjects")).toBeNull();
    expect(screen.queryByTestId("pm-todo-row-todoWorkflows")).toBeNull();

    const row = screen.getByTestId("pm-dashboard-row");
    expect(row.getAttribute("aria-current")).toBeNull();
    fireEvent.click(row);
    expect(mocks.setActivePane).toHaveBeenCalledWith("dashboard");
    // 另两组不受影响。
    expect(screen.getByTestId("pm-project-row-p-1")).toBeTruthy();
    expect(screen.getByTestId("pm-workflow-row-w-1")).toBeTruthy();
  });

  it("marks the dashboard row as the current page when it is the focused pane", () => {
    mocks.activePane = "dashboard";
    render(<PmSidebar />);
    expect(
      screen.getByTestId("pm-dashboard-row").getAttribute("aria-current"),
    ).toBe("page");
  });

  it("shows a red attention dot on 工作台 when approvals are waiting", () => {
    mocks.approvals = [{ id: "t-1" }, { id: "t-2" }];
    render(<PmSidebar />);
    expect(screen.getByTestId("pm-dashboard-row-approval-dot")).toBeTruthy();
    expect(mocks.loadApprovals).toHaveBeenCalled();
  });

  it("hides the 工作台 attention dot when the approval queue is empty", () => {
    render(<PmSidebar />);
    expect(screen.queryByTestId("pm-dashboard-row-approval-dot")).toBeNull();
  });

  it("routes a row click to its own group and moves the right pane with it", () => {
    render(<PmSidebar />);
    fireEvent.click(screen.getByTestId("pm-workflow-row-w-1"));
    expect(mocks.selectWorkflow).toHaveBeenCalledWith("w-1");
    expect(mocks.setActivePane).toHaveBeenCalledWith("workflows");

    fireEvent.click(screen.getByTestId("pm-project-row-p-1"));
    expect(mocks.selectProject).toHaveBeenCalledWith("p-1");
    expect(mocks.setActivePane).toHaveBeenCalledWith("projects");
  });
});

describe("PmSidebar — the `+` menu", () => {
  it("opens one menu carrying both creation entries", () => {
    render(<PmSidebar />);
    fireEvent.click(screen.getByRole("button", { name: "pm.addMenuAria" }));
    expect(screen.getByTestId("pm-add-menu-new-project")).toBeTruthy();
    expect(screen.getByTestId("pm-add-menu-new-workflow")).toBeTruthy();
  });

  it("opens the project dialog and closes the menu", () => {
    render(<PmSidebar />);
    fireEvent.click(screen.getByRole("button", { name: "pm.addMenuAria" }));
    fireEvent.click(screen.getByTestId("pm-add-menu-new-project"));
    expect(mocks.openProjectCreate).toHaveBeenCalled();
    expect(screen.queryByTestId("pm-add-menu-new-workflow")).toBeNull();
  });

  it("opens the workflow dialog and closes the menu", () => {
    render(<PmSidebar />);
    fireEvent.click(screen.getByRole("button", { name: "pm.addMenuAria" }));
    fireEvent.click(screen.getByTestId("pm-add-menu-new-workflow"));
    expect(mocks.openWorkflowCreate).toHaveBeenCalled();
    expect(screen.queryByTestId("pm-add-menu-new-project")).toBeNull();
  });
});

describe("PmSidebar — one focused group at a time", () => {
  it("marks only the pane-following group as focused", () => {
    mocks.activePane = "projects";
    render(<PmSidebar />);
    expect(
      screen.getByTestId("pm-project-banner").getAttribute("data-focused"),
    ).toBe("true");
    expect(
      screen.getByTestId("pm-workflow-banner").getAttribute("data-focused"),
    ).toBe("false");
  });

  it("moves the focus to the workflow group without collapsing the other one", () => {
    mocks.activePane = "workflows";
    render(<PmSidebar />);
    expect(
      screen.getByTestId("pm-workflow-banner").getAttribute("data-focused"),
    ).toBe("true");
    expect(
      screen.getByTestId("pm-project-banner").getAttribute("data-focused"),
    ).toBe("false");
    // Focus is not collapse: both groups stay expanded.
    expect(
      screen.getByTestId("pm-project-banner").getAttribute("aria-expanded"),
    ).toBe("true");
    expect(screen.getByTestId("pm-project-row-p-1")).toBeTruthy();
  });

  it("highlights the selected row only inside the focused group", () => {
    mocks.activePane = "workflows";
    mocks.selectedProject = PROJECT;
    mocks.selectedWorkflow = WORKFLOW;
    render(<PmSidebar />);
    // The workflow row carries the selected styling…
    expect(
      screen.getByTestId("pm-workflow-row-w-1").getAttribute("aria-current"),
    ).toBe("page");
    // …the project row does not, even though it still holds its own selection.
    expect(
      screen.getByTestId("pm-project-row-p-1").getAttribute("aria-current"),
    ).toBeNull();
  });
});

describe("PmSidebar — creating an entity moves the focus with it", () => {
  // The `+` entries are the only way to reach a create dialog; whichever one
  // the user picked is also the answer to "which pane does the right side
  // follow". Without this, the entity lands in the store and stays unselected
  // on screen — "created, but nothing happened".
  it("focuses the project group when the project entry is used", () => {
    mocks.activePane = "workflows";
    render(<PmSidebar />);
    fireEvent.click(screen.getByRole("button", { name: "pm.addMenuAria" }));
    fireEvent.click(screen.getByTestId("pm-add-menu-new-project"));
    expect(mocks.setActivePane).toHaveBeenCalledWith("projects");
    expect(mocks.openProjectCreate).toHaveBeenCalled();
  });

  it("focuses the workflow group when the workflow entry is used", () => {
    mocks.activePane = "projects";
    render(<PmSidebar />);
    fireEvent.click(screen.getByRole("button", { name: "pm.addMenuAria" }));
    fireEvent.click(screen.getByTestId("pm-add-menu-new-workflow"));
    expect(mocks.setActivePane).toHaveBeenCalledWith("workflows");
    expect(mocks.openWorkflowCreate).toHaveBeenCalled();
  });
});

describe("PmSidebar — the workflow group's own states", () => {
  it("says it is loading instead of claiming there are none", () => {
    mocks.workflows = [];
    mocks.loadingWorkflows = true;
    render(<PmSidebar />);
    expect(screen.getByText("common.loading")).toBeTruthy();
    expect(screen.queryByText("pm.noWorkflowsYet")).toBeNull();
  });

  it("reports a load failure with a retry, not an empty list", () => {
    mocks.workflows = [];
    mocks.workflowError = "503";
    render(<PmSidebar />);
    expect(screen.getByText("pm.workflowsLoadFailed")).toBeTruthy();
    expect(screen.queryByText("pm.noWorkflowsYet")).toBeNull();
    fireEvent.click(screen.getByTestId("pm-workflow-retry"));
    expect(mocks.loadWorkflows).toHaveBeenCalled();
  });

  it("keeps the rows it already has when a reload fails", () => {
    mocks.workflowError = "503";
    render(<PmSidebar />);
    expect(screen.getByTestId("pm-workflow-row-w-1")).toBeTruthy();
    expect(screen.queryByText("pm.workflowsLoadFailed")).toBeNull();
  });

  it("renders the status once — trailing only, never duplicated in meta", () => {
    // A workflow with no description and no tasks used to show its status in
    // both the meta line and the trailing slot.
    mocks.workflows = [{ ...WORKFLOW, description: "" }];
    render(<PmSidebar />);
    // The mocked `t` returns the key unchanged, which is exactly what the
    // helper treats as "no translation" — so the label falls back to the raw
    // status. One occurrence, not two.
    expect(screen.getAllByText("draft")).toHaveLength(1);
  });
});
