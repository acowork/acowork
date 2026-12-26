/**
 * useTaskReviewBadge — 右侧 rail 任务 tile 上的审批红点。
 *
 * 只回答一个问题：「这个会话的任务列表里，有几张卡在等人类裁决」
 * （`needsHumanReview`：`submitted` 待验收 + `pending` 待批准开工 ——
 * ADR-125 修订 2026-12 恢复了后者，两者都由这里计数）。
 * 红点由 rail 决定藏不藏（面板正显示任务时就别提示了）。
 *
 * 调用点只有一处（`AppLayout` 的 rail），所以它同时是这份数据的**唯一**装载口：
 * - 会话身份二选一 —— bot 单聊看 `assignee` 作用域，项目群聊看 `project` 作用域，
 *   与两个任务面板自己加载的那份是同一个作用域，红点数和面板里的卡片永远一致；
 * - `null` = 现在不该算（不在 chat 视图 / DM / 没选中会话）：**不装载、不监听**。
 *   这一条不是防御性代码 —— PM 视图与这里共用 `usePmBoardStore`（同一时刻只装
 *   一份 `tasks`），在这里按会话作用域装载会把 PM 看板的作用域挤掉，而
 *   `load` 换作用域时会清空列表、丢弃在途响应，PM 视图会停在空看板上。
 *
 * 新鲜度靠事件，不靠轮询：先在会话作用域静默装一次，之后只在
 * - `user-chat-changed`（user 服务每次 append 后打的空门铃）：agent 交活 / 新建
 *   任务必然伴随它在本会话里的一次发言，内容无关，只当"该重读了"；尾部防抖
 *   吃掉一个回合里的连续 append；
 * - `mqtt-status` 重连：门铃是 live-only，断线期间的那几声会丢，重连补一次。
 *
 * 监听器跟着"有没有作用域"进出（不是模块级单例）：它的寿命就该等于这份列表的
 * 寿命，一个 chat 视图之外没人需要它刷新。`disposed` 关掉另一个竞态 ——
 * `listen()` 异步解析，StrictMode 双挂载或快速换会话时清理可能先跑，晚到的
 * `unlisten` 必须立刻自裁，否则留下一条永不注销的监听（ChatPanel 的
 * `desktop://file-drop` 踩过同一个坑）。
 *
 * ponytail: `user-chat-changed` 是搭车，不是 PM 自己的推送通道。若哪天 pm 服务
 * 发交活事件（像 doc 的 `acowork/doc/tree/changed`），把这两条 `listen` 换成
 * 那条主题即可，其余不动。
 */

import { useEffect, useMemo } from "react";
import { listen } from "@tauri-apps/api/event";
import { log } from "../../lib/logger";
import {
  assigneeScope,
  projectScope,
  sameScope,
  usePmBoardStore,
  type PmBoardScope,
} from "../../stores/pm/boardStore";

/** 一个 agent 回合会连打好几声门铃 —— 尾部防抖合并成一次重读。 */
const DOORBELL_DEBOUNCE_MS = 1_500;

/** 静默重读当前作用域（`reload` 自己判空 / 判作用域）。 */
function reloadSafe(reason: string): void {
  usePmBoardStore
    .getState()
    .reload()
    .catch((e: unknown) => log.warn(`[pm:review-badge] ${reason}:`, e));
}

/** 会话身份：bot 单聊给 `agentId`，项目群聊给 `projectId`；都不给 = 不算。 */
export interface ChatTaskOwner {
  agentId?: string | null;
  projectId?: string | null;
}

export function useTaskReviewBadge(chat: ChatTaskOwner): number {
  const { agentId = null, projectId = null } = chat;
  const scope = useMemo<PmBoardScope | null>(
    () => (agentId ? assigneeScope(agentId) : projectId ? projectScope(projectId) : null),
    [agentId, projectId],
  );

  // 计数是原始值不是新引用：满足 store 的 selector 契约，而且只有数量真的变了
  // 才会把宿主重渲染一次。
  //
  // 数的是**服务端计数**而不是 `s.tasks`：服务端分页之后 `tasks` 只有每列一页，
  // 数出来的会是"本页有几张待裁决"，不是"一共有几张"。
  // `needsHumanReview` 覆盖的两批各有出处：`submitted` 整列读列总数，
  // 待批准开工（`pending` + `review_status=pending`）读单独数回来的那份。
  const count = usePmBoardStore((s) =>
    scope && sameScope(s.scope, scope)
      ? (s.columnTotals.submitted ?? 0) + s.reviewAwaitingStart
      : 0,
  );

  useEffect(() => {
    if (!scope) return;
    // 首拉：按这个会话的作用域装载（此刻 store 里可能是空的，`reload` 无从下手）。
    const s = usePmBoardStore.getState();
    const first =
      scope.kind === "project"
        ? s.loadTasks(scope.id, { silent: true })
        : s.loadAssigned(scope.id, { silent: true });
    first.catch((e: unknown) => log.warn("[pm:review-badge] initial load:", e));

    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const wake = (reason: string) => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        reloadSafe(reason);
      }, DOORBELL_DEBOUNCE_MS);
    };
    const unlisteners: Array<() => void> = [];
    const keep = (p: Promise<() => void>) =>
      void p
        .then((un) => (disposed ? un() : unlisteners.push(un)))
        .catch((e: unknown) => log.warn("[pm:review-badge] listen:", e));
    // 别的账号的门铃这里不筛：多一次静默重读，比多存一份"我是谁"便宜。
    keep(listen("user-chat-changed", () => wake("chat changed")));
    keep(
      listen<{ connected: boolean }>("mqtt-status", (e) => {
        if (e.payload.connected) wake("mqtt reconnect");
      }),
    );

    return () => {
      disposed = true;
      if (timer) clearTimeout(timer);
      for (const un of unlisteners) un();
    };
  }, [scope]);

  return count;
}