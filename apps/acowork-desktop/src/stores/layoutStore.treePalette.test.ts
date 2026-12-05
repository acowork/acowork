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
  it("maps Ctrl+Shift+F to search and Ctrl+Shift+N to create", () => {
    expect(paletteModeForShortcut(key({ key: "f", ctrlKey: true, shiftKey: true }))).toBe("search");
    expect(paletteModeForShortcut(key({ key: "n", ctrlKey: true, shiftKey: true }))).toBe("create");
    // Upper case when Shift is held — the mapping must not care.
    expect(paletteModeForShortcut(key({ key: "F", ctrlKey: true, shiftKey: true }))).toBe("search");
    expect(paletteModeForShortcut(key({ key: "N", ctrlKey: true, shiftKey: true }))).toBe("create");
  });

  it("accepts Cmd on macOS", () => {
    expect(paletteModeForShortcut(key({ key: "f", metaKey: true, shiftKey: true }))).toBe("search");
  });

  it("ignores every other combination", () => {
    expect(paletteModeForShortcut(key({ key: "f", ctrlKey: true }))).toBeNull();
    expect(paletteModeForShortcut(key({ key: "f", shiftKey: true }))).toBeNull();
    expect(paletteModeForShortcut(key({ key: "f", ctrlKey: true, shiftKey: true, altKey: true }))).toBeNull();
    // Ctrl+Shift+P is the blocked Print/command key, not the palette.
    expect(paletteModeForShortcut(key({ key: "p", ctrlKey: true, shiftKey: true }))).toBeNull();
  });
});