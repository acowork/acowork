/**
 * PmDashboard — 五段工作台的契约。
 *
 * 钉住四件事：
 *  1. 一页里同时摆着 **Me / Bots / Projects / Workflows / Docs** 五段
 *     （不是五个视图，也不是三张卡）；
 *  2. 每段是**真数据**：Me 的两条队列各管一件事（我该干的 / 我该批的），
 *     Projects / Workflows 只列「此刻在跑」的容器，Docs 只列今天动过的文档；
 *  3. **取不到 ≠ 0**：来源 unavailable 时画「—」+ 重试，绝不出 0；
 *  4. **口径不混**：bot token 是全期累计（缺失画「—」），不是窗口内的量。
 *
 * store 用真的（`setState` / 真 API mock 灌数据），只 mock 网络与 i18n ——
 * 派生逻辑一旦从 `lib/dashboard/*` 漏回组件，这里会红。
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
vi.mock("../../components/common/AgentAvatar", () => ({
  AgentAvatar: () => <span data-testid="agent-avatar" />,
}));

const apiMocks = vi.hoisted(() => ({
  listPendingReviews: vi.fn(async () => [] as Array<Record<string, unknown>>),
  reviewTask: vi.fn(async () => ({}) as Record<string, unknown>),
  listWorkflows: vi.fn(async () => [] as Array<Record<string, unknown>>),
  listAssignedTasks: vi.fn(async () => [] as Array<Record<string, unknown>>),
  listTasksByStatus: vi.fn(async () => [] as Array<Record<string, unknown>>),
  taskStats: vi.fn(async () => ({
    window: "week",
    since: null,
    totals: { done: 0, submitted: 0, rejected: 0, open: 0 },
    buckets: [],
  })),
  containerStats: vi.fn(async () => ({
    window: "week",
    since: null,
    containers: [] as Array<Record<string, unknown>>,
  })),
}));
// 部分 mock：只换网络口子，其余（`PmApiError` 等）保持真的 —— 换掉模块的
// 类型导出，store 里的 `instanceof pmApi.PmApiError` 会当场炸。
vi.mock("../../lib/pm-api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../lib/pm-api")>();
  return {
    ...actual,
    listPendingReviews: apiMocks.listPendingReviews,
    reviewTask: apiMocks.reviewTask,
    listWorkflows: apiMocks.listWorkflows,
    listAssignedTasks: apiMocks.listAssignedTasks,
    listTasksByStatus: apiMocks.listTasksByStatus,
    taskStats: apiMocks.taskStats,
    containerStats: apiMocks.containerStats,
  };
});

const docMocks = vi.hoisted(() => ({
  listRequests: vi.fn(async () => [] as Array<Record<string, unknown>>),
  listLibraries: vi.fn(async () => [] as Array<Record<string, unknown>>),
  getTree: vi.fn(async () => ({ dir_id: "", name: "", path: "", files: [], dirs: [] })),
  getDoc: vi.fn(async (docId: string) => ({
    meta: {
      doc_id: docId,
      name: docId,
      version: 1,
      created_at: "",
      updated_at: "",
      deleted: false,
    },
    content: "",
  })),
}));
vi.mock("../../lib/doc-api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../lib/doc-api")>();
  return {
    ...actual,
    listRequests: docMocks.listRequests,
    listLibraries: docMocks.listLibraries,
    getTree: docMocks.getTree,
    getDoc: docMocks.getDoc,
  };
});

/** 「Bot workload」是服务端分页的一个端点：一页 20 行，翻页再调一次。 */
const workloadMocks = vi.hoisted(() => ({
  fetchBotWorkload: vi.fn(async () => noBots()),
}));
/** 默认：一只上报过的 bot 都没有（空排行，不是"取不到"）。 */
function noBots() {
  return {
    page: 0,
    pageSize: 20,
    pageCount: 1,
    total: 0,
    totalTokens: 0,
    totalWorkedMs: 0,
    rows: [] as { instanceId: string; tokens: number; workedMs: number }[],
  };
}
vi.mock("../../lib/dashboard/botWorkload", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../lib/dashboard/botWorkload")>();
  return { ...actual, fetchBotWorkload: workloadMocks.fetchBotWorkload };
});

import { PmDashboard } from "./PmDashboard";
import { useAgentStore } from "../../stores/agentStore";
import { useAuthStore } from "../../stores/authStore";
import { useChatStore } from "../../stores/chatStore";
import { useDashboardStore } from "../../stores/dashboardStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useLayoutStore } from "../../stores/layoutStore";
import { usePmApprovalStore } from "../../stores/pm/approvalStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useWorkingClockStore } from "../../stores/workingClockStore";

const ME = "u-me";

const WORKFLOW = {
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
};

function task(overrides: Record<string, unknown>) {
  return {
    id: "t-1",
    title: "Task",
    status: "pending",
    review_status: "not_required",
    priority: "normal",
    project_id: "p-1",
    workflow_id: null,
    assignee: ME,
    reviewer: ME,
    created_by: ME,
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    description: "",
    type: "task",
    depends_on: [],
    attachments: [],
    result: null,
    due_at: null,
    start_at: null,
    dispatched_at: null,
    dispatch_attempts: 0,
    claimed_at: null,
    submitted_at: null,
    is_blocked: false,
    blocked_by: [],
    depth: 0,
    parent_id: null,
    ...overrides,
  };
}

function library(dirId: string, title: string) {
  return {
    dir_id: dirId,
    name: title,
    parent_dir_id: null,
    created_at: "",
    updated_at: "",
    name_locked: false,
    metadata: {},
  };
}

function todayDoc(docId: string, name: string) {
  return {
    doc_id: docId,
    name,
    version: 1,
    created_at: new Date().toISOString(),
    updated_at: new Date().toISOString(),
    deleted: false,
    creator: ME,
    ext: null,
  };
}

beforeEach(() => {
  cleanup();
  vi.clearAllMocks();
  useDashboardStore.getState().reset();
  useDocEditorStore.setState({
    doc: null,
    content: "",
    dirty: false,
    saving: false,
    loading: false,
    mode: "preview",
    conflict: false,
    saveError: null,
    lastSavedAt: null,
    pendingOpenDocId: null,
    pendingNav: null,
    openingDocId: null,
    openTabIds: [],
    tabLabels: {},
    tabStash: {},
    activeTabId: null,
    pendingCloseTabId: null,
  });
  apiMocks.listPendingReviews.mockResolvedValue([]);
  apiMocks.listAssignedTasks.mockResolvedValue([]);
  apiMocks.listTasksByStatus.mockResolvedValue([]);
  apiMocks.taskStats.mockResolvedValue({
    window: "week",
    since: null,
    totals: { done: 0, submitted: 0, rejected: 0, open: 0 },
    buckets: [],
  });
  apiMocks.listWorkflows.mockResolvedValue([WORKFLOW]);
  docMocks.listRequests.mockResolvedValue([]);
  docMocks.listLibraries.mockResolvedValue([library("dir-lib", "研发")]);
  docMocks.getTree.mockResolvedValue({ dir_id: "dir-lib", name: "研发", path: "", files: [], dirs: [] });
  workloadMocks.fetchBotWorkload.mockResolvedValue(noBots());

  useAuthStore.setState({
    account: { user_id: ME, username: "me", display_name: "Me" } as never,
  });
  useAgentStore.setState({ agents: {}, selectedAgentId: null } as never);
  useChatStore.setState({ agentStates: {} } as never);
  useWorkingClockStore.setState({ workingSince: {} } as never);
  useLayoutStore.setState({ navViewRequest: null, navViewRequestSeq: 0 });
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
      {
        // p-9 是历史卡里那个"这周干完 1 件、此刻没在跑"的项目 —— 它得在
        // 调用方的项目清单里，否则新契约（只画叫得出名字的容器）会把它丢掉。
        id: "p-9",
        title: "Idle",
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
    workflows: [WORKFLOW],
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
  it("puts the five sections on one page", () => {
    render(<PmDashboard onOpenTask={() => {}} />);
    expect(screen.getByTestId("pm-dashboard")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-me")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-bots")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-projects")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-workflows")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-docs")).toBeTruthy();
  });

  /**
   * 「我的未完成」和「等我审批」是两种等待，必须各自是一张卡 —— 同一块底上的
   * 两列会读成同一件事的两种说法。这条钉住的是**结构**，不是文字：三张卡
   * 互为兄弟、互不包含。
   */
  it("renders each Me block as its own card, none nested in another", () => {
    render(<PmDashboard onOpenTask={() => {}} />);
    const ids = [
      "pm-dashboard-me-open",
      "pm-dashboard-me-approvals",
      "pm-dashboard-me-stats",
    ];
    const cards = ids.map((id) => screen.getByTestId(id));
    for (const [i, card] of cards.entries()) {
      for (const [j, other] of cards.entries()) {
        if (i === j) continue;
        expect(card.contains(other)).toBe(false);
      }
    }
  });

  it("highlights the pending-approval count in red when the queue is non-empty", async () => {
    apiMocks.listPendingReviews.mockResolvedValue([
      task({
        id: "t-mine",
        title: "Mine",
        status: "submitted",
        review_status: "pending",
      }),
      task({
        id: "t-two",
        title: "Two",
        status: "submitted",
        review_status: "pending",
      }),
    ]);
    render(<PmDashboard onOpenTask={() => {}} />);
    const badge = await vi.waitFor(() =>
      screen.getByTestId("pm-dashboard-me-approvals-attention-count"),
    );
    expect(badge.textContent).toBe("2");
  });

  it("keeps the two Me queues apart: my open tasks vs what waits for my approval", async () => {
    apiMocks.listAssignedTasks.mockResolvedValue([
      task({ id: "t-open", title: "Open", status: "in_progress" }),
      task({ id: "t-done", title: "Done", status: "done" }),
      task({ id: "t-cancelled", title: "Cancelled", status: "cancelled" }),
    ]);
    apiMocks.listPendingReviews.mockResolvedValue([
      task({
        id: "t-review",
        title: "Please review",
        status: "submitted",
        review_status: "pending",
      }),
    ]);

    render(<PmDashboard onOpenTask={() => {}} />);

    await vi.waitFor(() => expect(screen.getByTestId("pm-dashboard-task-t-open")).toBeTruthy());
    // 完成 / 取消不算"未完成"。
    expect(screen.queryByTestId("pm-dashboard-task-t-done")).toBeNull();
    expect(screen.queryByTestId("pm-dashboard-task-t-cancelled")).toBeNull();
    // 审批队列是另一条流，不混进"未完成"。
    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-approval-t-review")).toBeTruthy(),
    );
    expect(screen.queryByTestId("pm-dashboard-task-t-review")).toBeNull();
  });

  it("lists only approvals whose effective reviewer is me", async () => {
    apiMocks.listPendingReviews.mockResolvedValue([
      task({ id: "t-mine", title: "Mine", status: "submitted", review_status: "pending", reviewer: ME }),
      task({ id: "t-other", title: "Theirs", status: "submitted", review_status: "pending", reviewer: "u-other" }),
    ]);
    render(<PmDashboard onOpenTask={() => {}} />);
    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-approval-t-mine")).toBeTruthy(),
    );
    expect(screen.queryByTestId("pm-dashboard-approval-t-other")).toBeNull();
  });

  it("approves from the queue without leaving the dashboard", async () => {
    apiMocks.listPendingReviews.mockResolvedValue([
      task({
        id: "t-mine",
        title: "Mine",
        status: "submitted",
        review_status: "pending",
      }),
    ]);
    render(<PmDashboard onOpenTask={() => {}} />);
    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-approve-t-mine")).toBeTruthy(),
    );
    fireEvent.click(screen.getByTestId("pm-dashboard-approve-t-mine"));
    await vi.waitFor(() => expect(apiMocks.reviewTask).toHaveBeenCalled());
    expect(apiMocks.reviewTask).toHaveBeenCalledWith("t-mine", true, undefined);
    // dashboardStore must drop the projected row immediately — not wait for
    // a view switch to re-call loadApprovals.
    await vi.waitFor(() =>
      expect(screen.queryByTestId("pm-dashboard-approval-t-mine")).toBeNull(),
    );
  });

  it("does not resurrect an approved card when a stale approvals fetch lands", async () => {
    let releaseFetch!: (tasks: Array<Record<string, unknown>>) => void;
    const pending = new Promise<Array<Record<string, unknown>>>((resolve) => {
      releaseFetch = resolve;
    });
    const mine = task({
      id: "t-stale",
      title: "Stale",
      status: "submitted",
      review_status: "pending",
    });
    // First paint from a resolved load; second call (forced) hangs until we release.
    apiMocks.listPendingReviews
      .mockResolvedValueOnce([mine])
      .mockImplementationOnce(() => pending);

    render(<PmDashboard onOpenTask={() => {}} />);
    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-approve-t-stale")).toBeTruthy(),
    );

    // Start a silent reload that will complete with the pre-review snapshot.
    const reload = useDashboardStore
      .getState()
      .loadApprovals(ME, { force: true });

    fireEvent.click(screen.getByTestId("pm-dashboard-approve-t-stale"));
    await vi.waitFor(() => expect(apiMocks.reviewTask).toHaveBeenCalled());
    await vi.waitFor(() =>
      expect(screen.queryByTestId("pm-dashboard-approval-t-stale")).toBeNull(),
    );

    releaseFetch([mine]);
    await reload;
    expect(screen.queryByTestId("pm-dashboard-approval-t-stale")).toBeNull();
  });

  it("paints a red attention badge when a live workflow has submitted work", async () => {
    apiMocks.listTasksByStatus.mockResolvedValue([
      task({
        id: "t-w-sub",
        title: "Need review",
        status: "submitted",
        workflow_id: "w-1",
        project_id: null,
      }),
    ]);
    render(<PmDashboard onOpenTask={() => {}} />);
    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-workflow-attention-w-1")).toBeTruthy(),
    );
    expect(screen.getByTestId("pm-dashboard-workflow-attention-w-1").textContent).toBe("1");
  });

  it("shows only containers that have a task running, and routes a row into the container", async () => {
    apiMocks.listTasksByStatus.mockResolvedValue([
      task({ id: "t-p", title: "In project", status: "in_progress", project_id: "p-1" }),
      task({ id: "t-w", title: "In workflow", status: "in_progress", workflow_id: "w-1" }),
    ]);

    render(<PmDashboard onOpenTask={() => {}} />);

    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-project-p-1")).toBeTruthy(),
    );
    expect(screen.getByTestId("pm-dashboard-workflow-w-1")).toBeTruthy();

    fireEvent.click(screen.getByTestId("pm-dashboard-project-p-1"));
    expect(usePmProjectStore.getState().selected?.id).toBe("p-1");
    expect(usePmWorkflowStore.getState().activePane).toBe("projects");

    fireEvent.click(screen.getByTestId("pm-dashboard-workflow-w-1"));
    expect(usePmWorkflowStore.getState().selected?.id).toBe("w-1");
    expect(usePmWorkflowStore.getState().activePane).toBe("workflows");
  });

  it("says 'unavailable' instead of 0 when a source fails, and retries on demand", async () => {
    apiMocks.listTasksByStatus.mockRejectedValueOnce(new Error("pm down"));
    render(<PmDashboard onOpenTask={() => {}} />);

    await vi.waitFor(() => expect(screen.getAllByTestId("dashboard-unavailable").length).toBeGreaterThan(0));
    apiMocks.listTasksByStatus.mockResolvedValue([]);
    fireEvent.click(screen.getAllByText("pm.home.retry")[0]);
    await vi.waitFor(() =>
      expect(screen.queryAllByTestId("dashboard-unavailable").length).toBe(0),
    );
  });

  /**
   * 「本周完成」只能由服务端聚合给出：已完成的卡不在 `/tasks?assignee=` 的
   * 未完成集合里，前端数不出这个数。这里钉住两件事 —— 数字来自 `/stats`，
   * 且请求带上了本机时区（否则"本周"会错一天）。
   */
  it("reads the window's completed count from the server aggregate, not from the task list", async () => {
    apiMocks.listAssignedTasks.mockResolvedValue([]);
    apiMocks.taskStats.mockResolvedValue({
      window: "week",
      since: "2026-03-02",
      totals: { done: 7, submitted: 2, rejected: 1, open: 4 },
      buckets: [{ bucket: "2026-03-05", done: 7, submitted: 2, rejected: 1 }],
    });

    render(<PmDashboard onOpenTask={() => {}} />);

    await vi.waitFor(() => expect(screen.getByTestId("pm-dashboard-me-stats")).toBeTruthy());
    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-me-stats").textContent).toContain("7"),
    );
    // 历史卡只放窗口口径；"在途"在左边的实时卡上，数字不重复出现两次。
    expect(screen.queryByTestId("pm-dashboard-me-open-count")).toBeNull();
    const call = apiMocks.taskStats.mock.calls[0][0] as Record<string, unknown>;
    expect(call.scope).toBe("assignee");
    expect(call.window).toBe("week");
  });

  /** 聚合端点挂了：画「—」+ 重试，不是 0 —— 那会读成"这周一个都没完成"。 */
  it("never folds a failed stats call into 0", async () => {
    apiMocks.taskStats.mockRejectedValueOnce(new Error("pm down"));
    render(<PmDashboard onOpenTask={() => {}} />);

    await vi.waitFor(() => expect(screen.getAllByTestId("dashboard-unavailable").length).toBeGreaterThan(0));
    const row = screen.getByTestId("pm-dashboard-me-stats");
    expect(row.textContent).not.toContain("0");
    expect(row.textContent).toContain("—");
  });

  const workloadPage = (over: Record<string, unknown> = {}) => ({
    page: 0,
    pageSize: 20,
    pageCount: 1,
    total: 2,
    totalTokens: 1000,
    totalWorkedMs: 3 * 3_600_000,
    rows: [
      { instanceId: "inst-a", tokens: 1000, workedMs: 3 * 3_600_000 },
      { instanceId: "inst-b", tokens: 0, workedMs: 0 },
    ],
    ...over,
  });

  /**
   * 排行的一行：数字来自服务端那一页（不是浏览器按 bot 逐个拉），名字来自
   * agent store。整张卡只有一个请求 —— 不管装着多少只 bot。
   */
  it("draws the bot workload from the single paged endpoint", async () => {
    useAgentStore.setState({
      agents: {
        "inst-a": { meta: { instance_id: "inst-a", name: "Alpha bot", alive: true } },
        "inst-b": { meta: { instance_id: "inst-b", name: "Beta bot", alive: true } },
      },
    } as never);
    workloadMocks.fetchBotWorkload.mockResolvedValue(workloadPage());

    render(<PmDashboard onOpenTask={() => {}} />);

    await vi.waitFor(() =>
      expect(screen.getByTestId("pm-dashboard-bot-tokens-inst-a").textContent).toBe("1.0k"),
    );
    expect(screen.getByTestId("pm-dashboard-bot-history-inst-a").textContent).toContain("Alpha bot");
    expect(screen.getByTestId("pm-dashboard-bot-worked-inst-a").textContent).toBe(
      "pm.home.workedHours",
    );
    // 全集合总算在卡脚上：翻页不会改它。
    expect(screen.getByTestId("pm-dashboard-bots-worked-total").textContent).toContain(
      "pm.home.workedTotal",
    );
    expect(workloadMocks.fetchBotWorkload).toHaveBeenCalledTimes(1);
  });

  /**
   * 翻页 = 再拉一页。第 1 页只有 20 行；点下一页请求 page=1，而不是把上百
   * 行全画出来自己在浏览器里切。
   */
  it("asks the server for the next page instead of listing every bot", async () => {
    useAgentStore.setState({
      agents: Object.fromEntries(
        Array.from({ length: 25 }, (_, i) => [
          `inst-${i}`,
          { meta: { instance_id: `inst-${i}`, name: `Bot ${i}`, alive: true } },
        ]),
      ),
    } as never);
    const rows = Array.from({ length: 20 }, (_, i) => ({
      instanceId: `inst-${i}`,
      tokens: 1000 - i,
      workedMs: 0,
    }));
    workloadMocks.fetchBotWorkload.mockImplementation(async (page: number) => ({
      page,
      pageSize: 20,
      pageCount: 2,
      total: 25,
      totalTokens: 25_000,
      totalWorkedMs: 0,
      rows: page === 0 ? rows : rows.slice(0, 5).map((r, i) => ({ ...r, instanceId: `inst-${20 + i}` })),
    }));

    render(<PmDashboard onOpenTask={() => {}} />);

    await vi.waitFor(() =>
      expect(screen.getAllByTestId(/pm-dashboard-bot-history-/)).toHaveLength(20),
    );
    expect(screen.getByText("1/2")).toBeTruthy();

    fireEvent.click(screen.getByLabelText("pm.board.pageNext"));

    await vi.waitFor(() =>
      expect(screen.getAllByTestId(/pm-dashboard-bot-history-/)).toHaveLength(5),
    );
    expect(workloadMocks.fetchBotWorkload).toHaveBeenLastCalledWith(1);
    expect(workloadMocks.fetchBotWorkload).toHaveBeenCalledTimes(2);

    // 翻回第 1 页必须重新拉一次：缓存命中就短路会让图例和页码停在第 2 页，
    // 翻页按钮看着像坏的。饼图仍然只认第 1 页那一份，扇区数不变。
    fireEvent.click(screen.getByLabelText("pm.board.pagePrev"));

    await vi.waitFor(() =>
      expect(screen.getAllByTestId(/pm-dashboard-bot-history-/)).toHaveLength(20),
    );
    expect(workloadMocks.fetchBotWorkload).toHaveBeenLastCalledWith(0);
    expect(workloadMocks.fetchBotWorkload).toHaveBeenCalledTimes(3);
    expect(screen.getByText("1/2")).toBeTruthy();
  });

  it("lists today's documents and opens one through the single doc entry", async () => {
    docMocks.getTree.mockResolvedValue({
      dir_id: "dir-lib",
      name: "研发",
      path: "",
      files: [todayDoc("doc-1", "纪要")],
      dirs: [],
    });

    render(<PmDashboard onOpenTask={() => {}} />);

    await vi.waitFor(() => expect(screen.getByTestId("pm-dashboard-doc-doc-1")).toBeTruthy());

    fireEvent.click(screen.getByTestId("pm-dashboard-doc-doc-1"));
    await vi.waitFor(() =>
      expect(useDocEditorStore.getState().activeTabId).toBe("doc-1"),
    );
  });

  /**
   * 文档库把项目文档放在以**项目 id** 命名的目录下（`Projects/p-1/…`）。七行
   * 路径写着同一个 id 时一行都读不出区别，所以显示前换成项目名；名字没装载
   * 出来时保留 id，绝不留空。打开走的仍是真实路径 —— 换的只是显示。
   */
  it("shows the project name instead of its id in a document path", async () => {
    docMocks.getTree.mockResolvedValue({
      dir_id: "dir-plan",
      name: "技术方案",
      path: "Projects/p-1",
      files: [todayDoc("doc-2", "方案")],
      dirs: [],
    });

    render(<PmDashboard onOpenTask={() => {}} />);

    const row = await vi.waitFor(() => screen.getByTestId("pm-dashboard-doc-doc-2"));
    expect(row.textContent).toContain("Alpha");
    expect(row.textContent).not.toContain("p-1");

    fireEvent.click(row);
    await vi.waitFor(() =>
      expect(useDocEditorStore.getState().activeTabId).toBe("doc-2"),
    );
  });

  /**
   * 每一段都是「实时卡 + 历史卡」两张，各守一个口径：实时卡只列此刻在跑的，
   * 历史卡只回答「这个窗口内完成了多少」。合成一张卡时，切换时间窗口会让
   * 实时那一半跟着变口径 —— 那正是"一个卡片"读不出来的原因。
   */
  it("keeps a live card and a window card per section, on separate sources", async () => {
    apiMocks.listTasksByStatus.mockResolvedValue([
      task({ id: "t-p", title: "In project", status: "in_progress", project_id: "p-1" }),
    ]);
    apiMocks.containerStats.mockResolvedValue({
      window: "week",
      since: "2026-03-02",
      containers: [
        { container_id: "p-1", title: "Alpha", done: 5, submitted: 1, rejected: 0, open: 2 },
        { container_id: "p-9", title: "Idle", done: 1, submitted: 0, rejected: 0, open: 0 },
      ],
    });

    render(<PmDashboard onOpenTask={() => {}} />);

    // 实时卡：只有此刻真在跑的那个容器。
    await vi.waitFor(() => expect(screen.getByTestId("pm-dashboard-project-p-1")).toBeTruthy());
    expect(screen.queryByTestId("pm-dashboard-project-p-9")).toBeNull();

    // 历史卡：数字来自 `/stats/containers`，且**空闲容器也在**（p-9 这周干完
    // 1 件、此刻没在跑）。这是用户那句"历史数据被挤掉"的正解 —— 历史卡的输入
    // 是聚合表，不是任务表。
    const history = screen.getByTestId("pm-dashboard-projects-stats");
    // 列表升级成真表：表头说清列的口径，行里只放数。
    await vi.waitFor(() => expect(history.textContent).toContain("pm.home.colDone"));
    expect(
      screen.getByTestId("pm-dashboard-projects-stats-done-p-1").textContent,
    ).toContain("5");
    expect(
      screen.getByTestId("pm-dashboard-projects-stats-row-p-9"),
    ).toBeTruthy();
    // 历史卡只讲窗口口径：不画"在途"（那是实时卡的数字）。
    expect(history.textContent).not.toContain("pm.home.statRejected");

    // 两张卡是兄弟：历史卡挂在本段下，但不挂在实时卡里 —— 否则就不是两张卡。
    expect(screen.getByTestId("pm-dashboard-projects").contains(history)).toBe(true);
    expect(screen.getByTestId("pm-dashboard-projects-card").contains(history)).toBe(false);
    expect(screen.getByTestId("pm-dashboard-workflows-stats")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-bots-live")).toBeTruthy();
    expect(screen.getByTestId("pm-dashboard-bots-stats")).toBeTruthy();
  });

  it("keeps the bot totals in the card footer, not in the card body", () => {
    render(<PmDashboard onOpenTask={() => {}} />);
    const card = screen.getByTestId("pm-dashboard-bots-stats");
    // `footer={...}` 写在 `>` 之后就不是属性，而是正文里的字面文本 `footer=`。
    expect(card.textContent).not.toContain("footer=");
  });

  /**
   * 行是 bot 清单的一行 —— 点它必须**跳进那只 bot 的聊天**，而不是只把数字
   * 读一遍。契约与侧栏的 bot 叶子同一条：`selectAgent(id)`（它自己会 pin 会话、
   * 关掉正开着的群聊/私聊）+ `requestNavView("chat")`（把中栏从 PM 切回聊天）。
   */
  it("opens the bot's chat from a working row and from a workload legend row", async () => {
    useAgentStore.setState({
      agents: {
        "inst-a": { meta: { instance_id: "inst-a", name: "Alpha bot", alive: true } },
      },
    } as never);
    // 会话已经在场 → `selectAgent` 的 resolveActiveSession 直接 noop，测试不发请求。
    useChatStore.setState({ agentStates: { "inst-a": { activeSessionId: "s-1" } } } as never);
    useWorkingClockStore.setState({ workingSince: { "inst-a": null } });
    workloadMocks.fetchBotWorkload.mockResolvedValue(workloadPage());

    render(<PmDashboard onOpenTask={() => {}} />);

    const row = await vi.waitFor(() => screen.getByTestId("pm-dashboard-bot-inst-a"));
    expect(row.tagName).toBe("BUTTON");
    fireEvent.click(row);
    expect(useAgentStore.getState().selectedAgentId).toBe("inst-a");
    expect(useLayoutStore.getState().navViewRequest).toBe("chat");

    // 图例行同理：先清掉选中，再点一次，证明是这一行自己在起作用。
    useAgentStore.setState({ selectedAgentId: null } as never);
    useLayoutStore.setState({ navViewRequest: null, navViewRequestSeq: 0 });
    const legend = await vi.waitFor(() => screen.getByTestId("pm-dashboard-bot-history-inst-a"));
    fireEvent.click(legend);
    expect(useAgentStore.getState().selectedAgentId).toBe("inst-a");
    expect(useLayoutStore.getState().navViewRequest).toBe("chat");
  });

});