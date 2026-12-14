import { describe, expect, it } from "vitest";
import { clampToolbar, toolbarAnchor } from "./types";

const viewport = { width: 1200, height: 800 };
const bar = { width: 660, height: 40 };

describe("toolbarAnchor", () => {
  it("sits just under the selection when there is room", () => {
    expect(toolbarAnchor({ x: 100, y: 100, w: 200, h: 100 }, bar, viewport)).toEqual({
      left: 100,
      top: 208,
    });
  });

  it("pulls the bar back inside the right edge instead of overhanging it", () => {
    // Regression: a selection hugging the right edge pushed the bar (and Done)
    // off-screen because `left` was the selection's x with no clamp.
    expect(toolbarAnchor({ x: 1100, y: 100, w: 100, h: 40 }, bar, viewport).left).toBe(
      viewport.width - bar.width - 8,
    );
    expect(toolbarAnchor({ x: 600, y: 100, w: 600, h: 40 }, bar, viewport).left).toBe(
      viewport.width - bar.width - 8,
    );
  });

  it("keeps the bar above the bottom edge", () => {
    expect(toolbarAnchor({ x: 10, y: 700, w: 100, h: 90 }, bar, viewport).top).toBe(
      viewport.height - bar.height - 8,
    );
  });

  it("clamps a dragged position at both edges", () => {
    // The tools bar is draggable; the pointer may run past the viewport.
    expect(clampToolbar({ left: 5000, top: -80 }, bar, viewport)).toEqual({
      left: viewport.width - bar.width - 8,
      top: 8,
    });
  });
});
