/**
 * 工作时长（工作台 P2-A）的前端数据层。
 *
 * 数据链路与 token 统计同一条："HTTP 拉完整数据" —— 工作时长是 Runtime 侧
 * `session_working_intervals` 流水的聚合，经 Gateway
 * `GET /api/agents/{id}/working-stats` 透传，push 协议不携带它。
 *
 * ## 为什么不传窗口的绝对时间
 *
 * 只传 `window=week|month|all` + `tz_offset_minutes`，让服务端用**同一个**
 * 时区偏移去切窗口和分桶。"本周"是哪两天，取决于调用者所在时区；前端算好
 * 时间戳传过去，就会和服务端的日界对不上（前端用浏览器时区、服务端用 UTC）。
 */
import { getGatewayUrl } from "./config";
import { with503Retry } from "./httpRetry";
import { log } from "./logger";

/** 与 `acowork_sqlite::WorkingWindow` 同名的三个窗口。 */
export type WorkingWindow = "week" | "month" | "all";

/** 一个趋势桶：本地日 `YYYY-MM-DD` + 该日的毫秒数。 */
export interface WorkingBucket {
  bucket: string;
  working_ms: number;
}

/** Runtime 的 `GET /sessions/working-stats` 响应。 */
export interface WorkingStatsResponse {
  window: WorkingWindow;
  tz_offset_minutes: number;
  now_ms: number;
  /** 窗口起点的本地日期；`all` 为 null。 */
  since: string | null;
  total_ms: number;
  buckets: WorkingBucket[];
}

/**
 * 本机时区偏移（分钟，东为正）—— 东八区返回 480。
 *
 * `Date.getTimezoneOffset()` 的符号与直觉相反（西为正），所以这里取反：
 * 服务端与 PM 的 `/stats` 都用"东为正"这一套，传反了会把周界错一天。
 */
export function localTzOffsetMinutes(now: Date = new Date()): number {
  // `|| 0` 归一化 `−0`：UTC 机上是 `-0`，它与 `0` 在 `Object.is` 下不相等，
  // 带着它进 URL / 比较会变成一个只在 UTC 机器上出现的行为差异。
  return -now.getTimezoneOffset() || 0;
}

/**
 * 拉一只 bot 的窗口内工作时长；失败返回 `null`。
 *
 * 返回 `null` 而不是 0：卡片据此显示「—」+ 重试，而不是"本周工作了 0 小时"。
 */
export async function fetchAgentWorkingStats(
  agentId: string,
  window: WorkingWindow = "week",
  tzOffsetMinutes: number = localTzOffsetMinutes(),
): Promise<WorkingStatsResponse | null> {
  try {
    const query = `window=${window}&tz_offset_minutes=${tzOffsetMinutes}`;
    const resp = await with503Retry(
      () => fetch(`${getGatewayUrl()}/api/agents/${agentId}/working-stats?${query}`),
      { tag: `fetchAgentWorkingStats(${agentId})`, logger: log },
    );
    if (!resp.ok) return null;
    return (await resp.json()) as WorkingStatsResponse;
  } catch (e) {
    log.warn(`fetchAgentWorkingStats failed: ${String(e)}`);
    return null;
  }
}