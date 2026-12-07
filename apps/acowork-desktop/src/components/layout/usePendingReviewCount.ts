/**
 * usePendingReviewCount — 一个 bot 名下卡在「等人类裁决」上的任务数（`submitted`）。
 *
 * 自己取数，不走 `usePmBoardStore`：那份 store 同一时刻只装一份 tasks，
 * 作用域是 project / assignee 二选一 —— 在这里按会话装载会把 PM 看板的
 * 作用域挤掉（PM 视图正在画的项目看板会变成这个 bot 的待办）。
 *
 * 新鲜度靠两条门铃：
 * - `user-chat-changed`：agent 交活必然伴随它在本会话里的一次发言，尾部防抖
 *   吃掉一个回合里的连续 append；
 * - `PM_TASKS_REVIEWED`：人批完了。批准/驳回只落在 PM 的 store 里，不会产生
 *   聊天门铃 —— 少了这一条，红点会一直挂到下一次发言（切走再切回来才消失），
 *   而那一刻人正把 dialog 关掉，看到的是一颗「已经批完了」的红点。
 *
 * 计数与它的主人一起存：换 bot 时新数字要等一次往返，先把上一位的数画到新
 * bot 名下是可见的欺骗（有红点 → 一秒后消失）。
 *
 * 两个红点共用这一个数：标题栏的 bot 胶囊（TopContextCapsule）与
 * agent panels dialog 左侧导航的 Tasks 行 —— 两处必须是同一个口径，
 * 否则用户从胶囊点进 dialog 会发现红点消失。
 */
import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import * as pmApi from "../../lib/pm-api";
import { needsHumanReview } from "../../lib/pm-types";
import { log } from "../../lib/logger";

export function usePendingReviewCount(agentId: string | null): number {
  const [loaded, setLoaded] = useState<{
    agentId: string | null;
    count: number;
  }>({ agentId: null, count: 0 });

  useEffect(() => {
    if (!agentId) return;
    let alive = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const load = () => {
      pmApi
        .listPendingReviews()
        .then((tasks) => {
          if (!alive) return;
          setLoaded({
            agentId,
            count: tasks.filter(
              (t) => t.assignee === agentId && needsHumanReview(t),
            ).length,
          });
        })
        .catch((e: unknown) => log.warn("[capsule:review-dot]", e));
    };
    load();
    const wake = () => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(load, 1500);
    };
    const unlisten = listen("user-chat-changed", wake);
    // 审批是一次离散动作，没有连击 —— 不用走那 1.5s 的防抖。
    const onReviewed = () => load();
    window.addEventListener(pmApi.PM_TASKS_REVIEWED, onReviewed);
    return () => {
      alive = false;
      if (timer) clearTimeout(timer);
      window.removeEventListener(pmApi.PM_TASKS_REVIEWED, onReviewed);
      void unlisten
        .then((un) => un())
        .catch(() => {});
    };
  }, [agentId]);

  return loaded.agentId === agentId ? loaded.count : 0;
}
