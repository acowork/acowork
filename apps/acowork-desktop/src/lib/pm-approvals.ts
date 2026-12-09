/**
 * 「待我审批」的判定 —— dashboard 第三张卡片的数据口径。
 *
 * 两条事实分开：
 * - **谁该批**：`TaskResponse.reviewer`（服务端派生的生效审批人 =
 *   `reviewer_id ?? 容器 owner`）。前端**不自己算** —— 转让群主后审批人跟着
 *   走，这条规则只有服务端一处实现（`crate::reviewer`）。这里只做相等判定。
 * - **批的是什么**：`status === "submitted"`（Agent 交活等验收）。
 *   创建审批（`pending + review_status=pending`，ADR-125 修订 2026-12 恢复）是
 *   **另一条队列**——批准开工，不是验收产出；这张卡量的是验收积压，不把两者
 *   混算（`needsHumanReview` 是"有没有裁决入口"的判断，口径不同，勿混用）。
 *
 * 纯函数放这里而不是视图里：视图只负责画，判定直接被测试钉住。
 */

import type { PmTaskResponse } from "./pm-types";

/** 这条任务是否在等人验收（不看人，只看状态）。 */
export function isPendingApproval(
  task: Pick<PmTaskResponse, "status" | "review_status">,
): boolean {
  return task.status === "submitted" && task.review_status === "pending";
}

/**
 * 从一批任务里挑出「该我批的」。
 *
 * `reviewer` 为空 = 没人可批（容器没有 owner / 显式清空），不归任何人 ——
 * 宁可卡片空着，也不要把别人的活塞给当前用户。
 */
export function approvalsForMe(
  tasks: ReadonlyArray<PmTaskResponse>,
  reviewerId: string,
): PmTaskResponse[] {
  if (!reviewerId) return [];
  return tasks.filter((t) => isPendingApproval(t) && (t.reviewer ?? "") === reviewerId);
}
