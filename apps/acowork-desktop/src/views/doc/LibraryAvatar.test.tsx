/**
 * The avatar's two shape paths, and why they differ.
 *
 * A line glyph has no shape of its own, so it needs the tile. The default
 * artwork is already a rounded tile — background, ~22% corners and internal
 * padding all live in the PNG — so putting it inside a tile is a mat inside a
 * mat, and the artwork floats in a ring of empty chrome (the reported defect:
 * "图标没撑满，边上留了太多 margin").
 */
import { beforeEach, describe, expect, it } from "vitest";
import { cleanup, render } from "@testing-library/react";
import { LibraryAvatar } from "./LibraryAvatar";
import { SIDEBAR_ROW_AVATAR_PX } from "../../lib/ui-styles";

beforeEach(() => cleanup());

describe("LibraryAvatar", () => {
  it("lets the self-contained artwork fill the slot, with no tile around it", () => {
    const { container } = render(<LibraryAvatar icon={null} />);
    const img = container.querySelector("img")!;
    // the img IS the avatar — nothing wraps it
    expect(img).toBe(container.firstChild);
    expect(img.style.width).toBe(`${SIDEBAR_ROW_AVATAR_PX}px`);
    expect(img.style.height).toBe(`${SIDEBAR_ROW_AVATAR_PX}px`);
    // no tile chrome: no ring, no surface background on an ancestor
    expect(container.querySelector(".ring-1")).toBeNull();
    expect(container.firstChild!.className).not.toContain("bg-surface-strong");
  });

  it("still seats a line glyph in the tile, at the glyph ratio", () => {
    const { container } = render(<LibraryAvatar icon="book-open" />);
    const tile = container.firstChild!;
    expect(tile.className).toContain("bg-surface-strong");
    expect(tile.className).toContain("ring-1");
    const glyph = tile.querySelector("svg")!;
    expect(glyph.style.width).toBe(`${Math.round(SIDEBAR_ROW_AVATAR_PX * 0.55)}px`);
  });

  it("scales the same rule down to the picker size", () => {
    const { container } = render(<LibraryAvatar icon={null} size={18} />);
    expect(container.querySelector("img")!.style.width).toBe("18px");
  });
});
