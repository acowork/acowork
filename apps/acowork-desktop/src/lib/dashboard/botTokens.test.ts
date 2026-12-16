/**
 * per-bot token 饼图的纯派生。
 *
 * 钉住三件事：
 *  1. **取不到 ≠ 0**：统计拉不到的 bot 不进饼图（没有扇区）、占比是 null，
 *     并被计入 `missing`（图例下方要写明有几个 bot 缺统计）；
 *  2. 占比按有统计的那些 bot 的总量算，排序是 token 降序在前；
 *  3. 图例分列：左列是排名靠前的一半。
 */
import { describe, expect, it } from "vitest";
import { buildBotTokenPie } from "./botTokens";
import { failedSource, loadingSource, okSource, type BotRow } from "./types";

function row(partial: Partial<BotRow> & { instanceId: string }): BotRow {
  return {
    name: partial.instanceId,
    avatar: null,
    version: null,
    builtinAvatarId: null,
    working: false,
    workingSince: null,
    tokens: okSource(0),
    workedMs: okSource(0),
    ...partial,
  } as BotRow;
}

describe("buildBotTokenPie", () => {
  it("shares the known tokens and keeps the unknown ones out of the pie", () => {
    const pie = buildBotTokenPie([
      row({ instanceId: "a", name: "A", tokens: okSource(750) }),
      row({ instanceId: "b", name: "B", tokens: okSource(250) }),
      row({ instanceId: "c", name: "C", tokens: failedSource<number>("nope") }),
      row({ instanceId: "d", name: "D", tokens: loadingSource<number>() }),
    ]);

    expect(pie.slices.map((s) => s.row.instanceId)).toEqual(["a", "b", "c", "d"]);
    expect(pie.slices.map((s) => s.sliced)).toEqual([true, true, false, false]);
    expect(pie.slices[0].sharePct).toBeCloseTo(75);
    expect(pie.slices[1].sharePct).toBeCloseTo(25);
    // 拉不到的那两个：占比是 null（不是 0），且要报出缺了几个。
    expect(pie.slices[2].sharePct).toBeNull();
    expect(pie.slices[3].sharePct).toBeNull();
    expect(pie.missing).toBe(2);
    // 只有两个扇区。
    expect(pie.geo).toHaveLength(2);
  });

  it("splits the legend into a leading column and the rest", () => {
    const rows = ["a", "b", "c", "d"].map((id) =>
      row({ instanceId: id, name: id, tokens: okSource(100) }),
    );
    const pie = buildBotTokenPie(rows);
    expect(pie.columns).toHaveLength(2);
    expect(pie.columns[0].map((s) => s.row.instanceId)).toEqual(["a", "b"]);
    expect(pie.columns[1].map((s) => s.row.instanceId)).toEqual(["c", "d"]);
  });

  it("keeps a single column when there is only one bot", () => {
    const pie = buildBotTokenPie([row({ instanceId: "a", tokens: okSource(1) })]);
    expect(pie.columns).toHaveLength(1);
  });
});
