/**
 * TasksColumnFlow — 有审批项的列默认展开（窄面板里的审批提示）。
 *
 * 钉住三条：
 *   1. 列里有 `needsHumanReview` 的卡片（submitted / pending+pending）→ 该列
 *      默认展开，其余列仍折叠（`KanbanColumn` 这里被替换成一个只报 `collapsed`
 *      的探针，测的是流程的折叠决策，不是卡片外观）；
 *   2. 用户点过列头之后以他的选择为准 —— 审批项还在也保持折叠（不会下一帧被
 *      自动展开抢回去）；
 *   3. 作用域没就绪（`ready=false`，store 里还是上一份数据）时一列都不展开，
 *      别按别人的任务给人弹审批。
 */
import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { TasksColumnFlow } from "./TasksColumnFlow";
import type { PmTaskResponse } from "../../lib/pm-types";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

const store: { tasks: PmTaskResponse[] } = { tasks: [] };

vi.mock("../../stores/pm/boardStore", () => ({
  usePmBoardStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      tasks: store.tasks,
      // 与真实实现同一条可见性规则（无父 / 父不在本列），这里只够用即可。
      columnRoots: (status: string) => store.tasks.filter((t) => t.status === status),
    }),
}));

vi.mock("../../stores/pm/taskDetailStore", () => ({
  usePmTaskDetailStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ openTask: () => {}, frames: [], clear: () => {} }),
}));

vi.mock("./TaskEditDialog", () => ({ TaskEditDialog: () => null }));

vi.mock("./KanbanColumn", () => ({
  KanbanColumn: ({
    status,
    collapsed,
    onToggleCollapsed,
  }: {
    status: string;
    collapsed?: boolean;
    onToggleCollapsed?: () => void;
  }) => (
    <button
      type="button"
      data-testid={`col-${status}`}
      data-collapsed={String(!!collapsed)}
      onClick={onToggleCollapsed}
    />
  ),
}));

function task(id: string, status: PmTaskResponse["status"], review: PmTaskResponse["review_status"]): PmTaskResponse {
  return {
    id,
    project_id: "p-1",
    title: id,
    description: "",
    type: "task",
    status,
    review_status: review,
    priority: "normal",
    assignee: null,
    due_at: null,
    start_at: null,
    dispatched_at: null,
    dispatch_attempts: 0,
    depends_on: [],
    attachments: [],
    result: null,
    created_by: "agent",
    created_at: "2026-10-01T00:00:00Z",
    updated_at: "2026-10-01T00:00:00Z",
    claimed_at: null,
    submitted_at: null,
    is_blocked: false,
    blocked_by: [],
    depth: 0,
    parent_id: null,
  } as PmTaskResponse;
}

const collapsed = (status: string) =>
  screen.getByTestId(`col-${status}`).getAttribute("data-collapsed");

describe("TasksColumnFlow auto-expand", () => {
  it("opens exactly the columns holding review items", () => {
    store.tasks = [
      task("t-1", "submitted", "pending"),
      // ADR-125 D5/D6: 这一行曾经也撑开"待办"列 —— 它是创建审批的残留形状。
      // 创建闸门取消后，`pending` 列里没有任何东西等人裁决，撑开它只会把注意力
      // 引到一张无事可做的卡上，而真正要看的 `submitted` 列已在上一条。
      task("t-2", "pending", "pending"),
      task("t-3", "pending", "approved"),
      task("t-4", "in_progress", "not_required"),
    ];
    render(<TasksColumnFlow ready pageSize={20} scopeKey="p-1" />);

    expect(collapsed("submitted")).toBe("false");
    expect(collapsed("pending")).toBe("true");
    expect(collapsed("in_progress")).toBe("true");
    expect(collapsed("done")).toBe("true");
  });

  it("keeps a column closed once the user folded it, review items or not", () => {
    store.tasks = [task("t-1", "submitted", "pending")];
    render(<TasksColumnFlow ready pageSize={20} scopeKey="p-1" />);
    expect(collapsed("submitted")).toBe("false");

    fireEvent.click(screen.getByTestId("col-submitted"));
    expect(collapsed("submitted")).toBe("true");
  });

  it("expands nothing while the data still belongs to another scope", () => {
    store.tasks = [task("t-1", "submitted", "pending")];
    render(<TasksColumnFlow ready={false} pageSize={20} scopeKey="p-1" />);

    for (const status of ["pending", "in_progress", "submitted", "done"]) {
      expect(collapsed(status)).toBe("true");
    }
  });
});