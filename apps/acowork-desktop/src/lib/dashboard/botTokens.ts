/**
 * Bots 段的 token 饼图 —— 纯派生（工作台约定：分组/排序只经 `lib/dashboard/*`
 * 的纯函数，组件只负责画）。
 *
 * 数据来自服务端的一页排行（`lib/dashboard/botWorkload.ts`），所以这一层不再
 * 做排序：**顺序是服务端按累计 token 降序定的**，这里只做三件事：
 *
 * - 饼图：只画**第 1 页**（全局前 20），其余合并成一片灰色的「其他」——
 *   上百只 bot 各画一片细扇区读不出任何东西，扇区数也不该随 bot 数增长；
 * - 占比：`tokens / totalTokens`（分母是全集合计，不是当页合计）；
 * - 图例：当前页那一屏，按列分好。
 *
 * 饼图吃的是第 1 页快照 + 全集合计，所以翻页只换图例，饼图不动。
 */
import { DONUT_PALETTE, pieSlices, UNKNOWN_SEGMENT_COLOR } from "../pie";
import type { BotLegendRow } from "./botWorkload";

/** 饼图最多单独画几片；第 21 名以后并入「其他」。 */
export const PIE_MAX_SLICES = 20;
/** 「其他」聚合片的 key（不是真的 instanceId，也不会撞上 uuid）。 */
export const OTHER_SEGMENT_KEY = "__other__";

/** 图例里的一行。 */
export interface BotTokenSlice {
  row: BotLegendRow;
  /** 累计 token。 */
  value: number;
  /** 占比（0-100），分母是全集合计。 */
  sharePct: number;
  /** 扇区颜色；排在 21 名之后的与「其他」同色（在饼图里它们就是那一片）。 */
  color: string;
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
  /** 饼图实际画的扇区：前 20 名 + 一片「其他」。 */
  segments: BotPieSegment[];
  /** 与 `segments` 一一对应的扇形角度。 */
  geo: { start: number; sweep: number }[];
  /** 「其他」这一片（bot 总数不超过 20 时是 `null`）。 */
  other: { count: number; value: number; sharePct: number } | null;
  /** 当前页的图例行，按列分好：卡片宽时两列，左列是这一页排名靠前的一半。 */
  columns: BotTokenSlice[][];
}

/** 饼图 + 图例的派生。`top` 是第 1 页那一份（全局前 20，翻页不变）。 */
export function buildBotTokenPie(input: {
  /** 当前页的行。 */
  rows: ReadonlyArray<BotLegendRow>;
  /** 第 1 页的行 —— 饼图只认这一份。 */
  top: ReadonlyArray<BotLegendRow>;
  /** 参与排行的 bot 总数（所有页）。 */
  total: number;
  /** 全部 bot 的累计 token 合计。 */
  totalTokens: number;
}): BotTokenPie {
  const { rows, top, total, totalTokens } = input;
  const sharePct = (value: number) =>
    totalTokens > 0 ? (value / totalTokens) * 100 : 0;
  const head = top.slice(0, PIE_MAX_SLICES);
  const colorOf = new Map(
    head.map((r, i) => [r.instanceId, DONUT_PALETTE[i % DONUT_PALETTE.length]]),
  );
  const segments: BotPieSegment[] = head.map((r) => ({
    key: r.instanceId,
    color: colorOf.get(r.instanceId) ?? UNKNOWN_SEGMENT_COLOR,
    value: r.tokens,
  }));
  const hiddenCount = Math.max(0, total - head.length);
  const hiddenValue = Math.max(
    0,
    totalTokens - head.reduce((s, r) => s + r.tokens, 0),
  );
  if (hiddenCount > 0) {
    segments.push({
      key: OTHER_SEGMENT_KEY,
      color: UNKNOWN_SEGMENT_COLOR,
      value: hiddenValue,
    });
  }
  const slices: BotTokenSlice[] = rows.map((row) => ({
    row,
    value: row.tokens,
    sharePct: sharePct(row.tokens),
    color: colorOf.get(row.instanceId) ?? UNKNOWN_SEGMENT_COLOR,
  }));
  const half = Math.ceil(slices.length / 2);
  return {
    segments,
    geo: pieSlices(segments.map((s) => s.value)),
    other:
      hiddenCount > 0
        ? { count: hiddenCount, value: hiddenValue, sharePct: sharePct(hiddenValue) }
        : null,
    columns: [slices.slice(0, half), slices.slice(half)].filter((c) => c.length > 0),
  };
}
