// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// The palette's two shortcuts, pinned where they can be reached: the keydown
// listener lives in AppLayout (a component test there drags in the whole
// Gateway/MQTT tree), so the mapping itself is a pure function and this is its
// only check. A drift here is silent — the palette simply never opens.
import { describe, expect, it } from "vitest";
import { paletteModeForShortcut } from "./layoutStore";

const key = (init: KeyboardEventInit & { key: string }) =>
  new KeyboardEvent("keydown", init);

describe("paletteModeForShortcut", () => {
  it("maps Alt+F to search and Alt+N to create", () => {
    expect(paletteModeForShortcut(key({ key: "f", code: "KeyF", altKey: true }))).toBe("search");
    expect(paletteModeForShortcut(key({ key: "n", code: "KeyN", altKey: true }))).toBe("create");
  });

  it("reads the physical key, so a mangled Alt glyph still maps", () => {
    // macOS Option+F / Option+N are dead keys producing "ƒ" / "˜".
    expect(paletteModeForShortcut(key({ key: "ƒ", code: "KeyF", altKey: true }))).toBe("search");
    expect(paletteModeForShortcut(key({ key: "˜", code: "KeyN", altKey: true }))).toBe("create");
  });

  it("ignores every other combination", () => {
    expect(paletteModeForShortcut(key({ key: "f", code: "KeyF" }))).toBeNull();
    expect(paletteModeForShortcut(key({ key: "n", code: "KeyN", shiftKey: true }))).toBeNull();
    expect(paletteModeForShortcut(key({ key: "f", code: "KeyF", ctrlKey: true, altKey: true }))).toBeNull();
    expect(paletteModeForShortcut(key({ key: "n", code: "KeyN", altKey: true, shiftKey: true }))).toBeNull();
    // Alt+P is not the palette.
    expect(paletteModeForShortcut(key({ key: "p", code: "KeyP", altKey: true }))).toBeNull();
  });
});
