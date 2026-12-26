/**
 * pm-list-columns — 列表视图剩下的派生链（树扁平化 → 分组），纯函数。
 *
 * 筛选 / 排序 / 分页已经在**服务端**（`api::tasks::refine` + `paginate`），这里
 * 不再有第二份实现 —— 曾经有的 `filterPmListTasks` / `paginatePmListGroups`
 * 已随服务端分页一起删掉。
 */
import { describe, expect, it } from "vitest";
import {
  DEFAULT_PM_LIST_COLUMNS,
  EMPTY_PM_LIST_FILTERS,
  NO_PM_LIST_SORT,
  UNASSIGNED,
  flattenPmListRows,
  groupPmListRows,
  hasActivePmListFilters,
  movePmListColumn,
  nextPmListSort,
  type PmListRow,
  type PmListSort,
} from "./pm-list-columns";
import type { PmTaskResponse, TaskStatus } from "./pm-types";

function task(
  id: string,
  overrides: Partial<PmTaskResponse> = {},
): PmTaskResponse {
  return {
    id,
    project_id: "p-1",
    title: `Task ${id}`,
    description: "",
    type: "task",
    status: "pending",
    review_status: "not_required",
    priority: "normal",
    assignee: null,
    due_at: null,
    start_at: null,
    dispatched_at: null,
    dispatch_attempts: 0,
    depends_on: [],
    attachments: [],
    result: null,
    created_by: "human",
    created_at: "2026-10-01T00:00:00Z",
    updated_at: "2026-10-01T00:00:00Z",
    claimed_at: null,
    submitted_at: null,
    is_blocked: false,
    blocked_by: [],
    depth: 0,
    parent_id: null,
    ...overrides,
  };
}

/** `n` root tasks, each with `kids` children. */
function forest(roots: number, kids = 0): PmTaskResponse[] {
  const out: PmTaskResponse[] = [];
  for (let r = 1; r <= roots; r += 1) {
    out.push(task(`r${r}`));
    for (let k = 1; k <= kids; k += 1) {
      out.push(task(`r${r}c${k}`, { parent_id: `r${r}`, depth: 1 }));
    }
  }
  return out;
}

const ids = (rows: PmListRow[]) => rows.map((r) => r.task.id);


describe("nextPmListSort", () => {
  it("cycles ascending → descending → off, restarting on a new column", () => {
    let s: PmListSort = NO_PM_LIST_SORT;
    s = nextPmListSort(s, "priority");
    expect(s).toEqual({ key: "priority", dir: 1 });
    s = nextPmListSort(s, "priority");
    expect(s.dir).toBe(-1);
    s = nextPmListSort(s, "priority");
    expect(s).toEqual(NO_PM_LIST_SORT);
    expect(nextPmListSort({ key: "status", dir: -1 }, "due_at")).toEqual({
      key: "due_at",
      dir: 1,
    });
  });

});

describe("flattenPmListRows", () => {
  it("keeps a subtree contiguous, children right after the parent", () => {
    const rows = flattenPmListRows(forest(2, 2), new Set());
    expect(ids(rows)).toEqual(["r1", "r1c1", "r1c2", "r2", "r2c1", "r2c2"]);
    expect(rows.map((r) => r.depth)).toEqual([0, 1, 1, 0, 1, 1]);
  });

  it("promotes orphans when the parent is filtered out", () => {
    const tasks = [task("r1"), task("r1c1", { parent_id: "r1", depth: 1 })];
    const onlyChild = tasks.filter((t) => t.id !== "r1");
    const rows = flattenPmListRows(onlyChild, new Set());
    expect(ids(rows)).toEqual(["r1c1"]);
    expect(rows[0].depth).toBe(0);
  });

  it("trims collapsed children out of the row set, keeping the parent", () => {
    // 折叠改变行集 = 改变页脚计数与分页装箱（一棵折叠的子树只占 1 行）。
    // 单元数（根任务数）不变，所以分页器不会因为你折叠了一下就多出一页。
    const rows = flattenPmListRows(forest(1, 2), new Set(["r1"]));
    expect(ids(rows)).toEqual(["r1"]);
  });

  it("survives cyclic parent_id garbage", () => {
    const tasks = [
      task("a", { parent_id: "b" }),
      task("b", { parent_id: "a" }),
    ];
    const rows = flattenPmListRows(tasks, new Set());
    expect(new Set(ids(rows)).size).toBe(rows.length);
  });
});

describe("groupPmListRows", () => {
  it("orders groups by data semantics (urgent first, unassigned last)", () => {
    const rows = flattenPmListRows(
      [
        task("t-1", { priority: "low" }),
        task("t-2", { priority: "urgent" }),
        task("t-3", { assignee: "i-1" }),
        task("t-4"),
      ],
      new Set(),
    );
    expect(groupPmListRows(rows, "priority").map((g) => g.id)).toEqual([
      "urgent",
      "normal",
      "low",
    ]);
    expect(groupPmListRows(rows, "assignee").map((g) => g.id)).toEqual(["i-1", UNASSIGNED]);
  });

  it("returns one anonymous group when grouping is off", () => {
    const rows = flattenPmListRows([task("t-1")], new Set());
    const groups = groupPmListRows(rows, "none");
    expect(groups).toHaveLength(1);
    expect(groups[0].id).toBe("");
  });
});

describe("movePmListColumn", () => {
  it("never moves the title column out of position 0", () => {
    expect(movePmListColumn(DEFAULT_PM_LIST_COLUMNS, "title", 1)).toEqual(
      DEFAULT_PM_LIST_COLUMNS,
    );
    expect(movePmListColumn(["title", "status", "priority"], "status", -1)).toEqual([
      "title",
      "status",
      "priority",
    ]);
  });

  it("swaps neighbours without mutating the input", () => {
    const before = ["title", "status", "priority"] as const;
    const next = movePmListColumn(before, "priority", -1);
    expect(next).toEqual(["title", "priority", "status"]);
    expect(before).toEqual(["title", "status", "priority"]);
  });
});

