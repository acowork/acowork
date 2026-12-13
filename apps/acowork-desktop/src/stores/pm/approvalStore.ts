/**
 * usePmApprovalStore — 「待我审批」这份数据（dashboard 第三张卡片）。
 *
 * 为什么单独一个 store，而不是塞进 `boardStore`：`boardStore` 同一时刻只装
 * 一份 `tasks`，并且那一份有归属（project / assignee 作用域）。dashboard
 * 的审批清单是**第三种**东西 —— 跨容器、按「生效审批人」过滤 —— 放进
 * boardStore 会污染它的作用域语义（PM 看板会突然画出别的任务）。
 *
 * 判定口径在 `lib/pm-approvals.ts`（纯函数），这里只管装载与动作。
 *
 * Selector 契约（与 boardStore 同一条）：`usePmApprovalStore((s) => ...)`
 * 必须返回稳定引用 —— 派生用 `useMemo`，不要在 selector 里 filter/map。
 */

import { create } from "zustand";
import i18n from "../../i18n";
import { showToast } from "../../components/common/ToastProvider";
import { log } from "../../lib/logger";
import * as pmApi from "../../lib/pm-api";
import { approvalsForMe } from "../../lib/pm-approvals";
import type { PmTaskResponse } from "../../lib/pm-types";

/** 同一份审批清单的复用窗口（与 boardStore 的 10s 一致）。 */
const CACHE_MS = 10_000;

interface PmApprovalState {
  /** 待我审批的任务（已按生效审批人过滤）。 */
  approvals: PmTaskResponse[];
  /** 这份数据是按谁过滤的 —— 换人（登出 / 换账号）必须重装。 */
  reviewerId: string | null;
  loading: boolean;
  error: string | null;
  updatedAt: number | null;
  load: (reviewerId: string, opts?: { silent?: boolean }) => Promise<void>;
  review: (taskId: string, approved: boolean, comment?: string) => Promise<boolean>;
  clear: () => void;
}

export const usePmApprovalStore = create<PmApprovalState>((set, get) => ({
  approvals: [],
  reviewerId: null,
  loading: false,
  error: null,
  updatedAt: null,

  load: async (reviewerId, { silent = false } = {}) => {
    if (!reviewerId) return;
    const state = get();
    const same = state.reviewerId === reviewerId;
    // 同一批审批的在途请求合并成一次；换人（登出 / 换账号）必须重装。
    if (state.loading && same) return;
    const fresh =
      state.updatedAt !== null &&
      same &&
      Date.now() - state.updatedAt < CACHE_MS;
    if (!silent && fresh) return;
    set({
      loading: !silent,
      error: null,
      // 换人先清空：否则上一位审批人的卡片会先被画出来一帧。
      ...(same ? {} : { approvals: [], reviewerId, updatedAt: null }),
    });
    // Stamp before the await so a review that lands mid-flight wins the
    // write — otherwise a stale listPendingReviews snapshot puts the
    // just-approved card back on the dashboard until the next remount.
    const startedAt = Date.now();
    try {
      const tasks = await pmApi.listPendingReviews();
      const approvals = approvalsForMe(tasks, reviewerId);
      // 响应回来时已经换人了 —— 丢掉，别把别人的审批落到当前用户头上。
      if (get().reviewerId !== reviewerId) return;
      const latest = get().updatedAt;
      if (latest !== null && latest >= startedAt) {
        set({ loading: false, error: null });
        return;
      }
      set({ approvals, reviewerId, loading: false, error: null, updatedAt: Date.now() });
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      log.warn("[pm:approval] load failed:", e);
      if (get().reviewerId !== reviewerId) return;
      set({ loading: false, error: message });
      if (!silent) {
        showToast({ type: "error", message: i18n.t("pm.approvalLoadFailed") });
      }
    }
  },

  /**
   * 批准 / 驳回。
   *
   * 不做乐观更新：审批清单里的一张卡被批准后直接从卡片上消失（列表语义），
   * 先乐观改成 done 再等服务端回来，中间那一帧会让人以为「批准了但卡片还在」。
   * 服务端为准 —— 失败就原样留在列表里，并弹错误。
   */
  review: async (taskId, approved, comment) => {
    try {
      await pmApi.reviewTask(taskId, approved, comment);
      set((s) => ({
        approvals: s.approvals.filter((t) => t.id !== taskId),
        updatedAt: Date.now(),
      }));
      showToast({
        type: "success",
        message: approved ? i18n.t("pm.approvalApproved") : i18n.t("pm.approvalRejected"),
      });
      return true;
    } catch (e) {
      log.warn("[pm:approval] review failed:", e);
      showToast({ type: "error", message: i18n.t("pm.approvalFailed") });
      return false;
    }
  },

  clear: () => set({ approvals: [], reviewerId: null, loading: false, error: null, updatedAt: null }),
}));
