/**
 * `useRejectionBlastRadius` — 驳回影响面在**看板那一层**算一次（ADR-125 D12）。
 *
 * 这个 hook 存在的原因本身就是被这一份测试钉住的三件事：
 *  1. 只给 `submitted` 的卡算（别的卡没有驳回按钮，算出来是浪费）；
 *  2. 每份 `tasks` 只算一次，卡片数量不参与成本（卡片自己算就是 N²）；
 *  3. 换了数组就重算 —— 不做跨渲染缓存，也就没有"忘了在乐观更新里失效"的坑。
 */
import { describe, expect, it } from "vitest";
import { renderHook } from "@testing-library/react";
import { useRejectionBlastRadius } from "./useRejectionBlastRadius";
import type { PmTaskResponse } from "../../lib/pm-types";

let seq = 0;

function task(over: Partial<PmTaskResponse> & { id: string }): PmTaskResponse {
  seq += 1;
  return {
    project_id: "p-1",
    title: over.id,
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
    created_at: `2026-10-01T00:00:${String(seq % 60).padStart(2, "0")}Z`,
    updated_at: "2026-10-01T00:00:00Z",
    claimed_at: null,
    submitted_at: null,
    is_blocked: false,
    blocked_by: [],
    depth: 0,
    parent_id: null,
    ...over,
  };
}

describe("useRejectionBlastRadius", () => {
  it("counts the consumers of every submitted card and nothing else", () => {
    const tasks = [
      task({ id: "up", status: "submitted" }),
      task({ id: "running", status: "in_progress", depends_on: [{ task_id: "up", kind: "blocks" }] }),
      task({ id: "waiting", status: "pending", depends_on: [{ task_id: "up", kind: "blocks" }] }),
      // 没有任何下游的提交卡：0（不是"没算"，是算出来 0）
      task({ id: "lonely", status: "submitted" }),
      task({ id: "not-submitted", status: "in_progress" }),
    ];
    const { result } = renderHook(() => useRejectionBlastRadius(tasks));

    expect(result.current.get("up")).toBe(1);
    expect(result.current.get("lonely")).toBe(0);
    // 非 submitted 的卡不进表：它们没有驳回入口。
    expect(result.current.has("not-submitted")).toBe(false);
  });

  it("reuses one computation per board version and redoes it on a new one", () => {
    const tasks = [
      task({ id: "up", status: "submitted" }),
      task({ id: "down", status: "in_progress", depends_on: [{ task_id: "up", kind: "blocks" }] }),
    ];
    const { result, rerender } = renderHook(
      ({ list }: { list: PmTaskResponse[] }) => useRejectionBlastRadius(list),
      { initialProps: { list: tasks } },
    );
    const first = result.current;
    // 同一个数组再渲染：同一个 Map 实例（没有重复计算）。
    rerender({ list: tasks });
    expect(result.current).toBe(first);

    // 新的一版看板（下游完成了）→ 新数组 → 重算。
    const next = tasks.map((t) =>
      t.id === "down" ? { ...t, status: "done" as const } : t,
    );
    rerender({ list: next });
    expect(result.current).not.toBe(first);
    expect(result.current.get("up")).toBe(1);
  });
});