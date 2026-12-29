/**
 * The chat tab strip must stay the SAME band as the file pane's strip.
 *
 * Both are `pt-[5px]` + tab + the strip's own `border-b`, and the shared
 * `TabUnderline` is `-bottom-px h-[2px]`, so an active tab's accent line sits ON
 * the hairline and the two hairlines are the same height across the pane
 * boundary. The chat strip used to add `min-h-[42px] pb-1`, which made it
 * taller: the underline floated a few pixels above its hairline, and the
 * hairlines no longer met the file pane's. jsdom paints nothing, so this is a
 * source assertion — the only cheap way to catch either class coming back.
 *
 * The class list itself lives in ONE place now (`TAB_STRIP_CN`, components/
 * common/tab.tsx) and every chat strip wears it: two copies of the string is
 * how the strips drifted apart, and the group chat's strip is the second
 * consumer.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { TAB_STRIP_CN } from "../common/tab";

const read = (p: string) => readFileSync(resolve(__dirname, "..", "..", p), "utf8");

/** Every literal className in a file. A source scan has no DOM, so the strip is
 *  found by what it wears rather than by where it sits in the tree. */
function classes(source: string): string[] {
  return [...source.matchAll(/className="([^"]+)"/g)].map((m) => m[1]);
}

const isStrip = (cls: string) =>
  cls.includes("pt-[5px]") && cls.includes("border-b border-border-divider");

describe("chat tab strip", () => {
  const fileSrc = read("components/editor/FileEditorPanel.tsx");
  const sessionSrc = read("components/chat/SessionTabBar.tsx");
  const groupSrc = read("components/chat/GroupChatTabBar.tsx");

  it("wears the file strip's grammar, so the underline lands on the hairline", () => {
    expect(classes(fileSrc).some(isStrip), "the reference strip moved").toBe(true);
    expect(isStrip(TAB_STRIP_CN)).toBe(true);
  });

  it("does not add bottom padding or a minimum height that floats the underline", () => {
    expect(TAB_STRIP_CN).not.toContain("pb-");
    expect(TAB_STRIP_CN).not.toContain("min-h-[42px]");
  });

  it("is worn by both chat strips — one string, no second copy", () => {
    for (const [name, src] of [
      ["SessionTabBar", sessionSrc],
      ["GroupChatTabBar", groupSrc],
    ]) {
      expect(src, `${name} must wear the shared strip`).toContain("TAB_STRIP_CN");
      // A literal `pt-[5px]` strip in either file would be the second copy.
      expect(classes(src).filter((c) => c.includes("pt-[5px]")).length, name).toBe(0);
    }
  });
});
