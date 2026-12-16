/**
 * 饼图几何 —— 两个界面共用这一份（Agent Status 的 per-model 饼图、
 * Dashboard 的 per-bot 饼图），所以它的两个退化情形必须钉住：
 *
 * 1. 独占 100% 的那一片：SVG arc 在 start == end 时什么都不画，整张图会
 *    凭空少一块；
 * 2. 张角必须按**原始度量比**算：拿四舍五入后的占比算，3×33.3% = 99.9%
 *    会留下可见的缝，占比小于 0.05% 的段也会整个消失。
 */
import { describe, expect, it } from "vitest";
import { pieSlices, slicePath } from "./pie";

describe("pieSlices", () => {
  it("splits the circle by the raw measure ratio", () => {
    const slices = pieSlices([1, 1, 1]);
    expect(slices.map((s) => Math.round(s.sweep))).toEqual([120, 120, 120]);
    expect(slices[0].start).toBe(0);
    expect(slices[1].start).toBeCloseTo(120);
    expect(slices[2].start).toBeCloseTo(240);
  });

  it("gives a 100% slice the whole circle", () => {
    const [only] = pieSlices([42]);
    expect(only.sweep).toBe(360);
    // 弧命令在 start == end 时不画东西 —— 必须走整圆的退化写法。
    expect(slicePath(only.start, only.sweep)).toContain("A 20 20 0 1 1");
  });

  it("yields no angle when there is nothing to draw", () => {
    expect(pieSlices([])).toEqual([]);
    expect(pieSlices([0, 0]).every((s) => s.sweep === 0)).toBe(true);
  });
});

describe("slicePath", () => {
  it("draws a wedge for a normal slice", () => {
    const d = slicePath(0, 90);
    expect(d.startsWith("M 21 21")).toBe(true);
    expect(d).toContain("A 20 20 0 0 1");
    expect(d.endsWith("Z")).toBe(true);
  });
});
