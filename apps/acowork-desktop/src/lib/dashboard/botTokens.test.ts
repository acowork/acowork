/**
 * per-bot token 饼图的纯派生。
 *
 * 钉住三件事：
 *  1. 饼图只画**第 1 页**（全局前 20），其余并成一片「其他」——扇区数不随
 *     bot 数增长，翻页（换 `rows`）也不动饼图；
 *  2. 占比分母是**全集合计**（`totalTokens`），不是当页合计；
 *  3. 图例按列分：左列是这一页排名靠前的一半。
 */
import { describe, expect, it } from "vitest";
import { buildBotTokenPie, OTHER_SEGMENT_KEY, PIE_MAX_SLICES } from "./botTokens";
import type { BotLegendRow } from "./botWorkload";

function row(instanceId: string, tokens: number): BotLegendRow {
  return { instanceId, name: instanceId, tokens, workedMs: 0 };
}

describe("buildBotTokenPie", () => {
  it("shares out of the whole set, not out of the page", () => {
    const pie = buildBotTokenPie({
      rows: [row("a", 750), row("b", 250)],
      top: [row("a", 750), row("b", 250)],
      total: 2,
      totalTokens: 2000,
    });

    expect(pie.segments.map((s) => s.key)).toEqual(["a", "b"]);
    expect(pie.geo).toHaveLength(2);
    // 750/2000，而不是 750/1000：全集合计里还有别页的 1000。
    expect(pie.columns[0][0].sharePct).toBeCloseTo(37.5);
    expect(pie.other).toBeNull();
  });

  it("rolls everything past the top 20 into one other segment", () => {
    const all = Array.from({ length: 25 }, (_, i) => row(`b${i}`, 100));
    const page3 = all.slice(20);
    const pie = buildBotTokenPie({
      rows: page3,
      top: all.slice(0, PIE_MAX_SLICES),
      total: all.length,
      totalTokens: 2500,
    });

    // 20 片 + 1 片「其他」 = 21。
    expect(pie.segments).toHaveLength(PIE_MAX_SLICES + 1);
    expect(pie.segments.at(-1)?.key).toBe(OTHER_SEGMENT_KEY);
    expect(pie.other).toEqual({ count: 5, value: 500, sharePct: 20 });
    // 第 3 页的名字一个都不在饼图里；它们的色点与「其他」同色。
    expect(pie.segments.map((s) => s.key)).not.toContain("b20");
    expect(pie.columns[0][0].color).toBe(pie.segments.at(-1)?.color);
  });

  it("leaves the pie alone when the page changes", () => {
    const all = Array.from({ length: 30 }, (_, i) => row(`b${i}`, 100));
    const top = all.slice(0, PIE_MAX_SLICES);
    const base = { top, total: all.length, totalTokens: 3000 };

    const p1 = buildBotTokenPie({ ...base, rows: all.slice(0, PIE_MAX_SLICES) });
    const p2 = buildBotTokenPie({ ...base, rows: all.slice(PIE_MAX_SLICES) });

    expect(p2.segments).toEqual(p1.segments);
    expect(p2.other).toEqual(p1.other);
  });

  it("splits the legend into a leading column and the rest", () => {
    const rows = ["a", "b", "c", "d"].map((id) => row(id, 100));
    const pie = buildBotTokenPie({
      rows,
      top: rows,
      total: rows.length,
      totalTokens: 400,
    });
    expect(pie.columns).toHaveLength(2);
    expect(pie.columns[0].map((s) => s.row.instanceId)).toEqual(["a", "b"]);
    expect(pie.columns[1].map((s) => s.row.instanceId)).toEqual(["c", "d"]);
  });

  it("keeps a single column when the page holds one bot", () => {
    const pie = buildBotTokenPie({
      rows: [row("a", 1)],
      top: [row("a", 1)],
      total: 1,
      totalTokens: 1,
    });
    expect(pie.columns).toHaveLength(1);
  });
});
