/**
 * Catalogue invariants for the library icon picker.
 *
 * Why a test for a constant table: the stored value is the **key**, not the
 * artwork (`DirMeta.icon` is an opaque string server-side), so renaming or
 * dropping a key silently turns every library that used it back into the
 * default icon — there is no migration to catch it. These assertions are the
 * only thing standing between a "tidy-up" and that data loss, and they also
 * pin the two things the picker's UX depends on: enough choice to distinguish
 * libraries, and no portrait glyphs from the avatar set.
 */

import { describe, expect, it } from "vitest";
import {
  LIBRARY_DEFAULT_ICON_SRC,
  LIBRARY_ICONS,
  LIBRARY_ICON_IDS,
  LIBRARY_ICON_PAGES,
  LIBRARY_ICON_PAGE_SIZE,
} from "./libraryIcons";

/** Keys that already shipped and may therefore be stored on disk today. */
const SHIPPED_KEYS = [
  "book-open",
  "book-marked",
  "notebook",
  "file-text",
  "scroll",
  "library",
  "folder",
  "folder-tree",
  "layers",
  "boxes",
  "archive",
  "graduation-cap",
];

describe("LIBRARY_ICONS", () => {
  it("keeps every key that is already persisted", () => {
    // Removing one is a data migration, not a refactor.
    for (const key of SHIPPED_KEYS) {
      expect(LIBRARY_ICONS[key], `${key} is persisted in DirMeta.icon`).toBeTruthy();
    }
  });

  it("offers a usable spread of choices", () => {
    expect(LIBRARY_ICON_IDS.length).toBeGreaterThanOrEqual(20);
  });

  it("fills three picker pages exactly — no ragged last page", () => {
    // `LibraryIconGrid` renders a fixed 5 × 6 page; a short page leaves holes
    // and an extra key needs a fourth page nobody asked for.
    expect(LIBRARY_ICON_PAGE_SIZE).toBe(30);
    expect(LIBRARY_ICON_PAGES).toBe(3);
    expect(LIBRARY_ICON_IDS.length).toBe(LIBRARY_ICON_PAGE_SIZE * LIBRARY_ICON_PAGES);
    expect(new Set(LIBRARY_ICON_IDS).size).toBe(LIBRARY_ICON_IDS.length);
  });

  it("never borrows the avatar set", () => {
    // `BUILTIN_ICONS` (`icon-NN`) is the agent/user portrait set; on a library
    // it reads as "a bot lives here".
    expect(LIBRARY_ICON_IDS.filter((id) => /^icon-/.test(id))).toEqual([]);
  });

  it("uses kebab-case keys, because the key is the tile's accessible name", () => {
    for (const id of LIBRARY_ICON_IDS) {
      expect(id).toMatch(/^[a-z][a-z0-9-]*$/);
    }
  });

  it("maps every key to a renderable component", () => {
    for (const [id, glyph] of Object.entries(LIBRARY_ICONS)) {
      // lucide icons are forwardRef objects; a stray string/undefined would
      // blow up inside <LibraryIcon> at render time, not at import time.
      expect(["function", "object"], `${id} must be a component`).toContain(typeof glyph);
      expect(glyph).toBeTruthy();
    }
  });

  it("keeps picker order equal to declaration order", () => {
    expect(LIBRARY_ICON_IDS).toEqual(Object.keys(LIBRARY_ICONS));
  });

  it("has product artwork as the default identity", () => {
    expect(LIBRARY_DEFAULT_ICON_SRC).toBeTruthy();
    expect(LIBRARY_ICONS).not.toHaveProperty("default");
  });
});
