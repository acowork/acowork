/**
 * useTaskReviewBadge — 红点的数据来源与新鲜度。
 *
 * 这是"不许轮询"和"别把 PM 视图的作用域挤掉"这两条约定的看门人，钉住三件事：
 *   1. 进会话只静默拉一次（按会话作用域，`loadTasks` / `loadAssigned`）；
 *   2. 挂载后**没有任何定时器**（`vi.getTimerCount() === 0`）—— 新鲜度全靠事件；
 *   3. 会话身份为空（不在 chat 视图 / DM）时既不装载也不监听 —— PM 视图与这里
 *      共用同一个 boardStore，多装一份就把看板挤空了；
 *   4. 门铃连着响 = 一次重读（尾部防抖），MQTT 重连也补一次，断线期间丢的补回来。
 */
import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { act, renderHook } from "@testing-library/react";

const h = vi.hoisted(() => {
  const handlers: Record<string, (e: unknown) => void> = {};
  const listens: string[] = [];
  const state = {
    scope: { kind: "project", id: "p-1" } as unknown,
    tasks: [] as Array<{ status: string; review_status: string }>,
    // 红点数的是**服务端计数**（服务端分页后 `tasks` 只有每列一页）：
    // `submitted` 整列读列总数，待批准开工读单独数回来的那份。
    columnTotals: {} as Record<string, number>,
    reviewAwaitingStart: 0,
    loadTasks: vi.fn(() => Promise.resolve()),
    loadAssigned: vi.fn(() => Promise.resolve()),
    reload: vi.fn(() => Promise.resolve()),
  };
  return { handlers, listens, state };
});

vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, cb: (e: unknown) => void) => {
    h.listens.push(name);
    h.handlers[name] = cb;
    return Promise.resolve(() => {});
  },
}));

vi.mock("../../stores/pm/boardStore", () => ({
  usePmBoardStore: Object.assign(
    (selector: (s: unknown) => unknown) => selector(h.state),
    { getState: () => h.state },
  ),
  sameScope: (a: { kind: string; id: string } | null, b: { kind: string; id: string } | null) =>
    !!a && !!b && a.kind === b.kind && a.id === b.id,
  projectScope: (id: string) => ({ kind: "project", id }),
  assigneeScope: (id: string) => ({ kind: "assignee", id }),
}));

import { useTaskReviewBadge } from "./useTaskReviewBadge";

const groupChat = { projectId: "p-1" };

describe("useTaskReviewBadge", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    h.listens.length = 0;
    for (const key of Object.keys(h.handlers)) delete h.handlers[key];
    h.state.loadTasks.mockClear();
    h.state.loadAssigned.mockClear();
    h.state.reload.mockClear();
  });
  afterEach(() => vi.useRealTimers());

  it("loads the session's list once, counts review items, and schedules nothing", () => {
    // ADR-125 修订 2026-12 把创建审批闸门恢复了，所以待裁决的是两批：
    // `submitted` 整列（列总数）+ `pending` 里待批准开工的那些（单独数）。
    // `pending + 已批准` 已经放行，不计数 —— 它在服务端那次计数里就被排除了。
    h.state.columnTotals = { pending: 5, submitted: 1 };
    h.state.reviewAwaitingStart = 1;
    const { result } = renderHook(() => useTaskReviewBadge(groupChat));

    expect(h.state.loadTasks).toHaveBeenCalledTimes(1);
    expect(h.state.loadTasks).toHaveBeenCalledWith("p-1", { silent: true });
    expect(result.current).toBe(2);
    // 没有 setInterval / 没有延迟定时器：红点不会自己转起来。
    expect(vi.getTimerCount()).toBe(0);
  });

  it("uses the assignee scope for a bot chat", () => {
    renderHook(() => useTaskReviewBadge({ agentId: "agent-1" }));

    expect(h.state.loadAssigned).toHaveBeenCalledWith("agent-1", { silent: true });
    expect(h.state.loadTasks).not.toHaveBeenCalled();
  });

  it("touches nothing while no chat task list is on screen", () => {
    h.state.columnTotals = { submitted: 3 };
    h.state.reviewAwaitingStart = 2;
    const { result } = renderHook(() => useTaskReviewBadge({ agentId: null, projectId: null }));

    expect(h.state.loadTasks).not.toHaveBeenCalled();
    expect(h.state.loadAssigned).not.toHaveBeenCalled();
    expect(h.listens).toEqual([]);
    expect(result.current).toBe(0);
  });

  it("re-reads on the chat doorbell (coalesced) and on MQTT reconnect", () => {
    renderHook(() => useTaskReviewBadge(groupChat));

    act(() => {
      h.handlers["user-chat-changed"]({ payload: { user_id: "u-1" } });
      h.handlers["user-chat-changed"]({ payload: { user_id: "u-1" } });
    });
    act(() => void vi.advanceTimersByTime(2_000));
    expect(h.state.reload).toHaveBeenCalledTimes(1);

    act(() => h.handlers["mqtt-status"]({ payload: { connected: false } }));
    act(() => void vi.advanceTimersByTime(2_000));
    expect(h.state.reload).toHaveBeenCalledTimes(1);

    act(() => h.handlers["mqtt-status"]({ payload: { connected: true } }));
    act(() => void vi.advanceTimersByTime(2_000));
    expect(h.state.reload).toHaveBeenCalledTimes(2);
  });
});