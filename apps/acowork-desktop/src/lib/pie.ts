/**
 * 饼图几何 —— 纯 SVG，不引图表库。
 *
 * Agent Status 的 per-model token 饼图与 Dashboard 的 per-bot token 饼图
 * 共用这一份：扇形算法写两遍，改一边忘了另一边，两个界面的饼就会对不上
 * （同样的度量、同样的起角方向）。
 *
 * 坐标系：viewBox 42×42，圆心 (21,21)，半径 20；0° 在 12 点方向，顺时针。
 */

/** 圆心 x。 */
export const PIE_CX = 21;
/** 圆心 y。 */
export const PIE_CY = 21;
/** 扇形半径。 */
export const PIE_R = 20;

/**
 * 饼图色板：8 色循环，兼顾 light/dark（中饱和度、避免纯语义色冲突）。
 * `UNKNOWN_SEGMENT_COLOR` 不在色板内循环，专供"没有数据"的那一段。
 */
export const DONUT_PALETTE = [
  "#6366f1", // indigo
  "#0ea5e9", // sky
  "#10b981", // emerald
  "#f59e0b", // amber
  "#ec4899", // pink
  "#8b5cf6", // violet
  "#14b8a6", // teal
  "#f97316", // orange
] as const;

export const UNKNOWN_SEGMENT_COLOR = "#9ca3af"; // gray-400

/** 极坐标 → 直角坐标（0° = 12 点方向，顺时针）。 */
export function polar(angleDeg: number): { x: number; y: number } {
  const rad = ((angleDeg - 90) * Math.PI) / 180;
  return { x: PIE_CX + PIE_R * Math.cos(rad), y: PIE_CY + PIE_R * Math.sin(rad) };
}

/**
 * 单个扇形的 `d` 属性。
 *
 * sweep ≥ 359.99° 时退化为整圆（`<circle>` 的 path 等价写法），因为 SVG
 * arc 命令在 start == end 时不画任何内容 —— 独占 100% 的那一片会凭空消失。
 */
export function slicePath(startAngle: number, sweep: number): string {
  if (sweep >= 359.99) {
    const top = polar(0);
    const bottom = polar(180);
    return `M ${PIE_CX} ${PIE_CY} L ${top.x} ${top.y} A ${PIE_R} ${PIE_R} 0 1 1 ${bottom.x} ${bottom.y} A ${PIE_R} ${PIE_R} 0 1 1 ${top.x} ${top.y} Z`;
  }
  const endAngle = startAngle + sweep;
  const s = polar(startAngle);
  const e = polar(endAngle);
  const largeArc = sweep > 180 ? 1 : 0;
  return `M ${PIE_CX} ${PIE_CY} L ${s.x} ${s.y} A ${PIE_R} ${PIE_R} 0 ${largeArc} 1 ${e.x} ${e.y} Z`;
}

/**
 * 按度量值切扇区：返回每段的起点角度与张角。
 *
 * 张角用**原始度量比**，不是四舍五入后的占比 —— 后者会留下可见的缝
 * （3×33.3% = 99.9%），也会让占比小于 0.05% 的段在图上消失却仍在图例里。
 */
export function pieSlices(values: readonly number[]): { start: number; sweep: number }[] {
  const total = values.reduce((s, v) => s + (Number.isFinite(v) ? v : 0), 0);
  let cursor = 0;
  return values.map((v) => {
    const safe = Number.isFinite(v) ? v : 0;
    const sweep = total > 0 ? (safe / total) * 360 : 0;
    const start = cursor;
    cursor += sweep;
    return { start, sweep };
  });
}
