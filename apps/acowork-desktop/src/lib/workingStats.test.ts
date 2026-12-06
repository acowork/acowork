/**
 * `lib/workingStats.ts` 的契约 —— 只钉那条最容易传反的：时区偏移的符号。
 *
 * 服务端（Runtime 账本与 PM `/stats`）都用"东为正"，而浏览器的
 * `getTimezoneOffset()` 是"西为正"。传反了的后果不是报错，是周界错一天：
 * 周一的数落到周日，整张卡片的"本周"从此不可信 —— 这种错没人会当场发现。
 */
import { describe, expect, it } from "vitest";
import { localTzOffsetMinutes } from "./workingStats";

/** 造一个"本地时间就是给定时区"的 Date：`getTimezoneOffset` 由运行环境决定，
 * 所以这里直接桩掉它，测试与跑测机器的时区无关。 */
function fakeDate(offsetMinutesWestOfUtc: number): Date {
  const d = new Date("2026-03-02T00:00:00Z");
  d.getTimezoneOffset = () => offsetMinutesWestOfUtc;
  return d;
}

describe("localTzOffsetMinutes", () => {
  it("reports east-of-UTC as positive, matching the servers", () => {
    // UTC+8 → 浏览器说 -480（西为正）→ 我们要 480。
    expect(localTzOffsetMinutes(fakeDate(-480))).toBe(480);
  });

  it("reports west-of-UTC as negative", () => {
    // UTC-5 → 浏览器说 300 → 我们要 -300。
    expect(localTzOffsetMinutes(fakeDate(300))).toBe(-300);
  });

  it("is zero on UTC", () => {
    expect(localTzOffsetMinutes(fakeDate(0))).toBe(0);
  });
});