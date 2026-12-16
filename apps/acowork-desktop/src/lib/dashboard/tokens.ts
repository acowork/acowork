/**
 * Bots 段的 token 口径 —— 用 Status 面板那套现成统计（设计评审 §7.3）。
 *
 * 数据源就是 `GET /api/agents/{id}/token-stats`（runtime 的 `token_stats` 派生
 * 索引），**没有时间维度**：这是全期累计，所以卡片的数字旁边必须写「累计」，
 * 不能挂在一个"本周"标签下面。
 */

import type { TokenStatsResponse } from "../types";
import { failedSource, okSource, type Source } from "./types";

/**
 * 一份 per-model 统计 → 一个累计数。
 *
 * 度量与 `ModelTokenDonut` 一致：`input + output`。cache 读写不进这个数 ——
 * 它们对"花了多少钱"有影响、对"用了多少 token"没有，混进来会让同一个 bot 在
 * 工作台和 Status 面板上给出两个不同的 token 数字。
 *
 * `null`（请求失败 / 服务未起）→ `unavailable`，不是 0。
 */
export function sumTokenStats(response: TokenStatsResponse | null): Source<number> {
  if (!response) return failedSource<number>("token-stats unavailable");
  let sum = 0;
  for (const item of response.items ?? []) {
    sum += (item.total_input ?? 0) + (item.total_output ?? 0);
  }
  return okSource(sum);
}

/** token 数字的可读化：避免 `1234567` 撑破卡片。 */
export function formatTokens(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return String(value);
}
