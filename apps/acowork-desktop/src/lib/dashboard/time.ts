/**
 * 工作台的时间口径 —— 纯函数。
 *
 * 放在这里而不是散在组件里，是因为"今天"这个词有三个数字口径各自用一次
 * （文档段过滤、工作时长文案、请求时间），而每处自己写一遍 `new Date()`
 * 的边界，评审时永远对不上。全部以**本地时区**当天 00:00 为界：用户看到的
 * "今天"就是自己这一天。
 */

/** 本地时区当天 00:00 的毫秒时间戳。 */
export function startOfLocalDay(nowMs: number): number {
  const d = new Date(nowMs);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** RFC 3339 时间戳是否落在 `nowMs` 所在的那一天（本地时区）。解析失败 → false。 */
export function isOnLocalDay(iso: string | null | undefined, nowMs: number): boolean {
  if (!iso) return false;
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return false;
  const day = startOfLocalDay(nowMs);
  return t >= day && t < day + 24 * 60 * 60 * 1000;
}

/** 工作时长拆成「小时 + 分钟」两段，单元测试直接钉它。 */
export interface DurationParts {
  hours: number;
  minutes: number;
}

/** 毫秒 → 时长分段。负数（时钟回拨 / 起点在未来）按 0 处理。 */
export function durationParts(ms: number): DurationParts {
  const safe = Number.isFinite(ms) && ms > 0 ? ms : 0;
  const totalMinutes = Math.floor(safe / 60_000);
  return {
    hours: Math.floor(totalMinutes / 60),
    minutes: totalMinutes % 60,
  };
}