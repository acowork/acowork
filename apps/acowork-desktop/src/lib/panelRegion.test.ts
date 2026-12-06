/**
 * panelRegion — the marker that says "this element is part of the floating
 * panel's region".
 *
 * The case that matters: a context menu opened inside the panel is
 * portalled to `document.body`, so it is no longer a DOM descendant of the
 * panel — but it IS part of the panel the reader is using, and the panel
 * must not retract while the pointer is choosing an item in it.
 */

import { describe, it, expect } from "vitest";

import { inPanelRegion } from "./panelRegion";

describe("inPanelRegion", () => {
  it("finds the region from a descendant", () => {
    const panel = document.createElement("div");
    panel.setAttribute("data-panel-region", "");
    const item = document.createElement("button");
    panel.appendChild(item);

    expect(inPanelRegion(item)).toBe(true);
    expect(inPanelRegion(panel)).toBe(true);
  });

  it("says no for an element outside it", () => {
    const outside = document.createElement("div");
    expect(inPanelRegion(outside)).toBe(false);
    expect(inPanelRegion(null)).toBe(false);
  });
});
