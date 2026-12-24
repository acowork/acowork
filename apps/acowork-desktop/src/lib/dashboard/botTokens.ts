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
 *
 * 规模纪律（上百只 bot 时）：
 * - 饼图只画前 20 名，第 21 名以后合并成**一片灰色的「其他」** —— 一圈几十片
 *   细扇区读不出任何东西，而扇区数不随 bot 数增长，饼图就是一份稳定的快照；
 * - 图例按页画（`BOT_LEGEND_PAGE_SIZE`），占比 / 排序仍按**全量**算：翻页只换
 *   图例的那一屏，不改变任何数字。
 */
import { DONUT_PALETTE, pieSlices, UNKNOWN_SEGMENT_COLOR } from "../pie";
import type { BotRow } from "./types";

/** 饼图最多单独画几片；第 21 名以后并入「其他」。 */
export const PIE_MAX_SLICES = 20;
/** 图例每页行数。 */
export const BOT_LEGEND_PAGE_SIZE = 20;
/** 「其他」聚合片的 key（不是真的 instanceId，也不会撞上 uuid）。 */
export const OTHER_SEGMENT_KEY = "__other__";

/** 一行 bot 在饼图里的样子。 */
export interface BotTokenSlice {
  row: BotRow;
  /** 累计 token；`null` = 统计拉不到（不是 0）。 */
  value: number | null;
  /** 占比（0-100）；`null` = 统计拉不到。 */
  sharePct: number | null;
  /** 扇区颜色；没有扇区（0 token / 统计缺失 / 排在第 21 名之后）时是灰点。 */
  color: string;
  /** 是否进饼图。 */
  sliced: boolean;
}

/** 饼图上的一个扇区：一只 bot，或者合并了第 21 名以后的「其他」。 */
export interface BotPieSegment {
  /** 图例行的 instanceId，或 `OTHER_SEGMENT_KEY`。 */
  key: string;
  color: string;
  value: number;
}

/** 饼图 + 图例的完整派生结果。 */
export interface BotTokenPie {
  /** 全部 bot 行，按上面的排序规则排好（分母与排名都按这一份算）。 */
  slices: BotTokenSlice[];
  /** 饼图实际画的扇区：前 20 名 + 一片「其他」。 */
  segments: BotPieSegment[];
  /** 与 `segments` 一一对应的扇形角度。 */
  geo: { start: number; sweep: number }[];
  /** 统计拉不到的 bot 数量（图例下方要写明）。 */
  missing: number;
  /** 「其他」这一片（不足 21 只时是 `null`）。 */
  other: { count: number; value: number; sharePct: number } | null;
  /** 夹回有效区间后的当前页（0 基）与总页数。 */
  page: number;
  pageCount: number;
  /** 当前页的图例行，按列分好：卡片宽时两列，左列是这一页排名靠前的一半。 */
  columns: BotTokenSlice[][];
}

/** 饼图 + 图例的纯派生。`page` 越界会被夹回最后一页（列表会在取数过程中变短）。 */
export function buildBotTokenPie(
  rows: ReadonlyArray<BotRow>,
  page = 0,
): BotTokenPie {
  const valued = rows
    .map((row) => ({
      row,
      value: row.tokens.state === "ok" ? row.tokens.data ?? 0 : null,
    }))
    .filter((x) => (x.value ?? 0) > 0)
    .sort((a, b) => (b.value ?? 0) - (a.value ?? 0));
  const total = valued.reduce((s, x) => s + (x.value ?? 0), 0);
  // 只有进饼图的前 20 名拿色板色；第 21 名以后在饼图里是灰的「其他」，
  // 图例的色点也跟着灰，否则同一个 bot 在图例里有颜色、在饼图里却找不到。
  const head = valued.slice(0, PIE_MAX_SLICES);
  const tail = valued.slice(PIE_MAX_SLICES);
  const colorOf = new Map(
    head.map((x, i) => [
      x.row.instanceId,
      DONUT_PALETTE[i % DONUT_PALETTE.length],
    ]),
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
  const otherValue = tail.reduce((s, x) => s + (x.value ?? 0), 0);
  const segments: BotPieSegment[] = [
    ...head.map((x) => ({
      key: x.row.instanceId,
      color: colorOf.get(x.row.instanceId) ?? UNKNOWN_SEGMENT_COLOR,
      value: x.value ?? 0,
    })),
    ...(tail.length > 0
      ? [{ key: OTHER_SEGMENT_KEY, color: UNKNOWN_SEGMENT_COLOR, value: otherValue }]
      : []),
  ];
  const pageCount = Math.max(1, Math.ceil(slices.length / BOT_LEGEND_PAGE_SIZE));
  const current = Math.min(Math.max(0, page), pageCount - 1);
  const pageRows = slices.slice(
    current * BOT_LEGEND_PAGE_SIZE,
    (current + 1) * BOT_LEGEND_PAGE_SIZE,
  );
  const half = Math.ceil(pageRows.length / 2);
  return {
    slices,
    segments,
    geo: pieSlices(segments.map((s) => s.value)),
    missing: slices.filter((s) => s.value == null).length,
    other:
      tail.length > 0
        ? {
            count: tail.length,
            value: otherValue,
            sharePct: total > 0 ? (otherValue / total) * 100 : 0,
          }
        : null,
    page: current,
    pageCount,
    columns: [pageRows.slice(0, half), pageRows.slice(half)].filter((c) => c.length > 0),
  };
}
