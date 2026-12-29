/**
 * `boardStore.reviewTask` — creation-approval optimistic update.
 *
 * The PM server has TWO review semantics keyed on `status` (see
 * `core/acowork-pm/src/store/tree.rs::review_task`):
 *
 *   - `submitted` — an Agent submitted its work; approve → `done`.
 *   - `pending` + `review_status=pending` — an Agent created the task and
 *     it awaits human approval to start; approve flips `review_status`
 *     only and the task STAYS `pending` (the Agent then claims it).
 *
 * The optimistic update has to mirror that split. If it blanket-wrote
 * `status: "done"` on approve, a freshly-approved creation-approval card
 * would flash into the Done column and then bounce back to Pending when
 * the server response landed — a visible jump on every approval click.
 */

import { describe, it, expect, vi, beforeEach } from "vitest";
import type { PmTaskResponse } from "../../lib/pm-types";

const mockReviewTask =
  vi.fn<(tid: string, approved: boolean, comment?: string) => Promise<PmTaskResponse>>();
const mockUpdateTask =
  vi.fn<(tid: string, patch: { status: string }) => Promise<PmTaskResponse>>();
const mockListColumn = vi.fn();

vi.mock("../../lib/pm-api", () => ({
  reviewTask: (tid: string, approved: boolean, comment?: string) =>
    mockReviewTask(tid, approved, comment),
  updateTask: (tid: string, patch: { status: string }) => mockUpdateTask(tid, patch),
  listProjectTaskColumn: (...args: unknown[]) => mockListColumn(...args),
}));
vi.mock("../../components/common/ToastProvider", () => ({ showToast: () => {} }));
vi.mock("../../lib/logger", () => ({
  log: { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
}));

const { usePmBoardStore } = await import("./boardStore");
const { PM_TASKS_REVIEWED } = await import("../../lib/pm-events");

function task(over: Partial<PmTaskResponse>): PmTaskResponse {
  return {
    id: "t-1",
    project_id: "p-1",
    title: "T",
    description: "",
    type: "task",
    status: "pending",
    review_status: "not_required",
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
  };
}

beforeEach(() => {
  usePmBoardStore.getState().clear();
  mockReviewTask.mockReset();
  mockUpdateTask.mockReset();
  mockListColumn.mockReset();
  mockListColumn.mockResolvedValue(emptyPage());
});

/** 每张列的响应信封：`total` 是列根数，列头数字就读它。 */
function emptyPage(total = 0) {
  return { items: [], total, offset: 0, limit: 20, returned: 0, has_more: false };
}

describe("reviewTask optimistic update", () => {
  it("approve on a creation-approval (pending) keeps status=pending", async () => {
    const t = task({ id: "t-a", status: "pending", review_status: "pending" });
    usePmBoardStore.setState({ tasks: [t], columnTotals: { pending: 1 } });

    // Capture the state the card sees *during* the request (before it resolves)
    let duringRequest: PmTaskResponse | undefined;
    mockReviewTask.mockImplementation(async () => {
      duringRequest = usePmBoardStore.getState().tasks[0];
      return { ...t, review_status: "approved" };
    });

    await usePmBoardStore.getState().reviewTask("t-a", true);

    expect(duringRequest?.status, "must not flash to done").toBe("pending");
    expect(duringRequest?.review_status).toBe("approved");
    const after = usePmBoardStore.getState().tasks[0];
    expect(after.status).toBe("pending");
    expect(after.review_status).toBe("approved");
    // 卡没换列 → 列头数字也不动。
    expect(usePmBoardStore.getState().columnTotals).toEqual({ pending: 1 });
  });

  it("approve on a submitted task still moves it to done", async () => {
    const t = task({ id: "t-b", status: "submitted", review_status: "not_required" });
    usePmBoardStore.setState({ tasks: [t], columnTotals: { submitted: 1, done: 0 } });
    mockReviewTask.mockResolvedValue({ ...t, status: "done", review_status: "approved" });

    await usePmBoardStore.getState().reviewTask("t-b", true);

    const after = usePmBoardStore.getState().tasks[0];
    expect(after.status).toBe("done");
    // 卡片离开待审核列：列头数字跟着走，不能停在 1。
    expect(usePmBoardStore.getState().columnTotals).toEqual({ submitted: 0, done: 1 });
  });

  it("reject moves both shapes to rejected", async () => {
    const t = task({ id: "t-c", status: "pending", review_status: "pending" });
    usePmBoardStore.setState({ tasks: [t], columnTotals: { pending: 1 } });
    mockReviewTask.mockResolvedValue({ ...t, status: "rejected", review_status: "rejected" });

    await usePmBoardStore.getState().reviewTask("t-c", false, "垃圾任务");

    const after = usePmBoardStore.getState().tasks[0];
    expect(after.status).toBe("rejected");
    expect(after.review_status).toBe("rejected");
    // rejected 不是看板列，只有 pending 那一格 −1。
    expect(usePmBoardStore.getState().columnTotals).toEqual({ pending: 0 });
  });

  it("rolls the column totals back with the task when the review fails", async () => {
    const t = task({ id: "t-d", status: "submitted", review_status: "not_required" });
    usePmBoardStore.setState({ tasks: [t], columnTotals: { submitted: 1, done: 0 } });
    mockReviewTask.mockRejectedValue(new Error("boom"));

    await usePmBoardStore.getState().reviewTask("t-d", true);

    expect(usePmBoardStore.getState().tasks[0].status).toBe("submitted");
    expect(usePmBoardStore.getState().columnTotals).toEqual({ submitted: 1, done: 0 });
  });
});

describe("column totals follow every column move", () => {
  it("moveTask shifts one card from the old column to the new one", async () => {
    const t = task({ id: "t-m", status: "pending" });
    usePmBoardStore.setState({
      tasks: [t],
      columnTotals: { pending: 1, in_progress: 0 },
    });
    mockUpdateTask.mockResolvedValue({ ...t, status: "in_progress" });

    await usePmBoardStore.getState().moveTask("t-m", "in_progress");

    expect(usePmBoardStore.getState().columnTotals).toEqual({ pending: 0, in_progress: 1 });
  });

  it("removeTask drops the card's column by one and never goes negative", () => {
    const t = task({ id: "t-r", status: "submitted" });
    usePmBoardStore.setState({ tasks: [t], columnTotals: { submitted: 1 } });

    usePmBoardStore.getState().removeTask("t-r");
    expect(usePmBoardStore.getState().columnTotals).toEqual({ submitted: 0 });

    // 服务端总数未知时（0）不倒扣。
    usePmBoardStore.setState({ tasks: [task({ id: "t-r2", status: "submitted" })], columnTotals: { submitted: 0 } });
    usePmBoardStore.getState().removeTask("t-r2");
    expect(usePmBoardStore.getState().columnTotals).toEqual({ submitted: 0 });
  });

  it("upsertTask counts a new card once and does not double-count an edit", () => {
    const t = task({ id: "t-u", status: "pending" });
    usePmBoardStore.setState({ tasks: [], columnTotals: {} });

    usePmBoardStore.getState().upsertTask(t);
    expect(usePmBoardStore.getState().columnTotals).toEqual({ pending: 1 });

    // 编辑同一张卡（同一列）：数字不该再涨。
    usePmBoardStore.getState().upsertTask({ ...t, title: "改了个标题" });
    expect(usePmBoardStore.getState().columnTotals).toEqual({ pending: 1 });
  });
});

describe("PM_TASKS_REVIEWED from another door", () => {
  it("reloads the board so the column totals come back from the server", async () => {
    // 初始：待审核列 1 张。
    mockListColumn.mockImplementation(async (_pid: string, q: { status: string }) =>
      emptyPage(q.status === "submitted" ? 1 : 0),
    );
    await usePmBoardStore.getState().loadTasks("p-1");
    expect(usePmBoardStore.getState().columnTotals.submitted).toBe(1);

    // 任务弹窗 / dashboard 那一扇门批掉了它：服务端那列空了，本 store 只会
    // 收到 `PM_TASKS_REVIEWED`。
    mockListColumn.mockResolvedValue(emptyPage());
    window.dispatchEvent(new Event(PM_TASKS_REVIEWED));

    await vi.waitFor(() => expect(usePmBoardStore.getState().columnTotals.submitted).toBe(0));
  });
});
