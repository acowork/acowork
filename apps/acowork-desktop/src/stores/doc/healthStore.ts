/**
 * useDocHealthStore — doc 服务健康检查（离线降级）。
 *
 * ⚠️ Selector 契约（强制）：selector 必须返回稳定引用（store 字段或函数引用），
 * 禁止在 selector 内创建新对象（zustand v5 useSyncExternalStore 陷阱），
 * 派生数据请 `useMemo`。
 *
 * 探测端点：`{gw}/api/doc/health`（doc_proxy 透明转发到 doc 进程 /health）。
 * 启动 + 每 30s 轮询；连续 3 次失败 → healthy=false（触发离线降级 UI）。
 *
 * 轮询住在这里（[`ensurePolling`]），不挂在任何一个视图上：doc 树同时出现在
 * 左侧导航和 chat 右侧面板，之前只有 Docs 视图在探，于是「先开右侧面板」的
 * 人一直停在 `healthy === null`（未探测）。
 */

import { create } from "zustand";
import { checkHealth } from "../../lib/doc-api";

interface DocHealthState {
  healthy: boolean | null; // null = 未探测
  consecutiveFailures: number;
  checking: boolean;

  check: () => Promise<boolean>;
  /** 幂等启动 30s 轮询 —— 谁先挂谁启动，全局只有这一个定时器。 */
  ensurePolling: () => void;
  markOffline: () => void;
}

const MAX_CONSECUTIVE_FAILURES = 3;

/** 模块级单例定时器；`null` = 还没人启动过轮询。桌面端进程级常驻，不清。 */
let pollTimer: ReturnType<typeof setInterval> | null = null;

export const useDocHealthStore = create<DocHealthState>((set, get) => ({
  healthy: null,
  consecutiveFailures: 0,
  checking: false,

  check: async () => {
    if (get().checking) return get().healthy ?? false;
    set({ checking: true });
    const ok = await checkHealth();
    if (ok) {
      set({ healthy: true, consecutiveFailures: 0, checking: false });
    } else {
      const failures = get().consecutiveFailures + 1;
      set({
        consecutiveFailures: failures,
        healthy: failures >= MAX_CONSECUTIVE_FAILURES ? false : get().healthy,
        checking: false,
      });
    }
    return ok;
  },

  ensurePolling: () => {
    if (pollTimer !== null) return;
    // 首次立即探一次，别让第一屏等满 30s。
    void get().check();
    pollTimer = setInterval(() => void get().check(), 30_000);
  },

  markOffline: () => set({ healthy: false, consecutiveFailures: MAX_CONSECUTIVE_FAILURES }),
}));
