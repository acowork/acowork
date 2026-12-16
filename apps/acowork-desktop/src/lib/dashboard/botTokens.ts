/**
 * Bots 段的 token 饼图 —— 纯派生（工作台约定：分组/排序只经 `lib/dashboard/*`
 * 的纯函数，组件只负责画）。
 *
 * 度量口径与 Agent Status 面板的 per-model 饼图一致：`input + output`
 * （见 `lib/dashboard/tokens.ts`），色板与扇形几何也共用一份（`lib/pie`）。
 *
 * 三条口径纪律：
 * - **取不到 ≠ 0**：统计拉不到的 bot 不进饼图，它那一行画「—」，并报出
 *   有几个 bot 的统计缺失 —— 把未知的算成 0，饼图就在撒谎；
 * - 占比按**有统计的那些 bot**的总量算（缺失的那几个没有分母可言）；
 * - 排序：有统计的按 token 降序在前，拉不到的排最后（它们没有占比可排）。
 */
import { DONUT_PALETTE, pieSlices, UNKNOWN_SEGMENT_COLOR } from "../pie";
import type { BotRow } from "./types";

/** 一行 bot 在饼图里的样子。 */
export interface BotTokenSlice {
  row: BotRow;
  /** 累计 token；`null` = 统计拉不到（不是 0）。 */
  value: number | null;
  /** 占比（0-100）；`null` = 统计拉不到。 */
  sharePct: number | null;
  /** 扇区颜色；没有扇区（0 token / 统计缺失）时是灰点。 */
  color: string;
  /** 是否进饼图。 */
  sliced: boolean;
}

/** 饼图 + 图例的完整派生结果。 */
export interface BotTokenPie {
  /** 全部 bot 行，按上面的排序规则排好。 */
  slices: BotTokenSlice[];
  /** 与 `slices` 里 `sliced` 的行一一对应的扇形角度。 */
  geo: { start: number; sweep: number }[];
  /** 统计拉不到的 bot 数量（图例下方要写明）。 */
  missing: number;
  /** 图例分列：左列是排名靠前的一半，右列是其余。 */
  columns: BotTokenSlice[][];
}

/** 饼图 + 图例的纯派生。 */
export function buildBotTokenPie(rows: ReadonlyArray<BotRow>): BotTokenPie {
  const valued = rows
    .map((row) => ({
      row,
      value: row.tokens.state === "ok" ? row.tokens.data ?? 0 : null,
    }))
    .filter((x) => (x.value ?? 0) > 0)
    .sort((a, b) => (b.value ?? 0) - (a.value ?? 0));
  const total = valued.reduce((s, x) => s + (x.value ?? 0), 0);
  const colorOf = new Map(
    valued.map((x, i) => [x.row.instanceId, DONUT_PALETTE[i % DONUT_PALETTE.length]]),
  );
  const shareOf = new Map(
    valued.map((x) => [
      x.row.instanceId,
      total > 0 ? ((x.value ?? 0) / total) * 100 : 0,
    ]),
  );
  const slices: BotTokenSlice[] = rows
    .map((row) => {
      const value = row.tokens.state === "ok" ? row.tokens.data ?? 0 : null;
      const sliced = value != null && value > 0;
      return {
        row,
        value,
        sharePct: sliced ? shareOf.get(row.instanceId) ?? 0 : value == null ? null : 0,
        color: sliced
          ? colorOf.get(row.instanceId) ?? UNKNOWN_SEGMENT_COLOR
          : UNKNOWN_SEGMENT_COLOR,
        sliced,
      };
    })
    .sort((a, b) => {
      if (a.sharePct == null && b.sharePct == null) return a.row.name.localeCompare(b.row.name);
      if (a.sharePct == null) return 1;
      if (b.sharePct == null) return -1;
      return b.sharePct - a.sharePct;
    });
  const half = Math.ceil(slices.length / 2);
  return {
    slices,
    geo: pieSlices(slices.filter((s) => s.sliced).map((s) => s.value ?? 0)),
    missing: slices.filter((s) => s.value == null).length,
    columns: [slices.slice(0, half), slices.slice(half)].filter((c) => c.length > 0),
  };
}
