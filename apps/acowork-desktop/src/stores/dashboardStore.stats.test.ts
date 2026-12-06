/**
 * `dashboardStore.loadStats` 的三条契约。
 *
 * 统计来自服务端聚合（`/api/pm/stats`），它的状态必须与任务清单**分开**：
 * 聚合失败不等于任务清单失败，切窗口不等于复用上一份缓存，晚到的旧窗口
 * 响应不能盖掉新窗口的数字。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

const apiMocks = vi.hoisted(() => ({
  taskStats: vi.fn(),
}));
vi.mock("../lib/pm-api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/pm-api")>();
  return { ...actual, taskStats: apiMocks.taskStats };
});
vi.mock("../lib/doc-api", () => ({
  listRequests: vi.fn(async () => []),
  listLibraries: vi.fn(async () => []),
  getTree: vi.fn(async () => ({ dir_id: "", name: "", path: "", files: [], dirs: [] })),
}));
vi.mock("../lib/tokenStats", () => ({ fetchAgentTokenStats: vi.fn(async () => null) }));

import { useDashboardStore } from "./dashboardStore";

function stats(done: number) {
  return {
    window: "week" as const,
    since: "2026-03-02",
    totals: { done, submitted: 0, rejected: 0, open: 1 },
    buckets: [{ bucket: "2026-03-05", done, submitted: 0, rejected: 0 }],
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  useDashboardStore.getState().reset();
});

describe("dashboardStore.loadStats", () => {
  it("asks for the current actor's assignee scope and keeps the window", async () => {
    apiMocks.taskStats.mockResolvedValue(stats(3));

    await useDashboardStore.getState().loadStats("u-me", "week");

    expect(apiMocks.taskStats).toHaveBeenCalledWith({
      scope: "assignee",
      scopeId: "u-me",
      window: "week",
    });
    const state = useDashboardStore.getState();
    expect(state.stats.state).toBe("ok");
    expect(state.stats.data?.totals.done).toBe(3);
    expect(state.statsWindow).toBe("week");
  });

  it("does not reuse one window's numbers for another", async () => {
    apiMocks.taskStats.mockResolvedValueOnce(stats(3)).mockResolvedValueOnce(stats(11));

    await useDashboardStore.getState().loadStats("u-me", "week");
    await useDashboardStore.getState().loadStats("u-me", "month");

    expect(apiMocks.taskStats).toHaveBeenCalledTimes(2);
    expect(useDashboardStore.getState().stats.data?.totals.done).toBe(11);
    expect(useDashboardStore.getState().statsWindow).toBe("month");
  });

  it("reports unavailable instead of zero when the aggregate fails", async () => {
    apiMocks.taskStats.mockRejectedValue(new Error("pm down"));

    await useDashboardStore.getState().loadStats("u-me", "week");

    const source = useDashboardStore.getState().stats;
    expect(source.state).toBe("unavailable");
    expect(source.data).toBeNull();
  });
});
