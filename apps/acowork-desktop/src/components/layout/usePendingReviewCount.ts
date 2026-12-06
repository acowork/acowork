/**
 * usePendingReviewCount — 一个 bot 名下卡在「等人类裁决」上的任务数（`submitted`）。
 *
 * 自己取数，不走 `usePmBoardStore`：那份 store 同一时刻只装一份 tasks，
 * 作用域是 project / assignee 二选一 —— 在这里按会话装载会把 PM 看板的
 * 作用域挤掉（PM 视图正在画的项目看板会变成这个 bot 的待办）。
 *
 * 新鲜度靠门铃：agent 交活必然伴随它在本会话里的一次发言
 * （`user-chat-changed`），尾部防抖吃掉一个回合里的连续 append。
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
  const [count, setCount] = useState(0);

  useEffect(() => {
    if (!agentId) {
      setCount(0);
      return;
    }
    let alive = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const load = () => {
      pmApi
        .listPendingReviews()
        .then((tasks) => {
          if (!alive) return;
          setCount(
            tasks.filter(
              (t) => t.assignee === agentId && needsHumanReview(t),
            ).length,
          );
        })
        .catch((e: unknown) => log.warn("[capsule:review-dot]", e));
    };
    load();
    const wake = () => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(load, 1500);
    };
    const unlisten = listen("user-chat-changed", wake);
    return () => {
      alive = false;
      if (timer) clearTimeout(timer);
      void unlisten
        .then((un) => un())
        .catch(() => {});
    };
  }, [agentId]);

  return count;
}
