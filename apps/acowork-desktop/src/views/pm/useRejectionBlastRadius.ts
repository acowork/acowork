/**
 * `useRejectionBlastRadius` — 一份看板数组 → 「每张待验收卡驳回后会撤回几个下游」。
 *
 * 为什么是看板级的 hook 而不是卡片自己算（ADR-125 D12）：
 *
 * - **层级**：数字是卡片的属性，但它是**整块看板**的派生量（下游可能在另一列、
 *   甚至另一棵树里）。让叶子卡片去扫全局数组，等于让表现层承担了不属于它的
 *   全局推导 —— 卡片会被迫订阅 `tasks`，任何一次 store 写入都让它重算。
 * - **规模**：单卡自算的成本是 `O(N·E)`，乘上卡片数就是 `O(N²·E)` 每次渲染。
 *   这里一次算完，`O(提交中的卡数 × N·E)`；而"提交中"的卡正是刻意保持很少的
 *   验收积压。
 * - **无缓存失效面**：`useMemo(tasks)` 的依赖就是数组身份，看板换了一版就重算。
 *   不做跨渲染的 Map 缓存，就没有"忘记在某条乐观更新路径上失效"这种坑。
 *
 * 只给 `submitted` 的卡算：只有它们会显示驳回按钮，别的卡拿到了也用不上。
 */
import { useMemo } from "react";
import { rejectionBlastRadius } from "../../lib/taskTree";
import type { PmTaskResponse } from "../../lib/pm-types";

export function useRejectionBlastRadius(
  tasks: PmTaskResponse[],
): Map<string, number> {
  return useMemo(() => {
    const counts = new Map<string, number>();
    for (const task of tasks) {
      if (task.status !== "submitted") continue;
      counts.set(task.id, rejectionBlastRadius(tasks, task.id).length);
    }
    return counts;
  }, [tasks]);
}