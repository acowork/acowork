/**
 * ONE avatar size for the whole window — sidebar rows, the chat strip, the
 * account row at the bottom of the sidebar, and every face in a chat
 * transcript. The only exception is the height-constrained top context capsule.
 *
 * It used to be two: 40 in the transcript, 28 in the lists, and 26 for the
 * account row — the same bot at three sizes three centimetres apart, which read
 * as three different objects.
 *
 * The size is a stylesheet knob (`--avatar-size` in globals.css), so this test
 * guards it from every side that could quietly re-fork it: the surfaces
 * themselves (a component that hard-codes a size is exactly the regression, and
 * jsdom cannot see it) and the number the tile math needs when there is no
 * stylesheet at all.
 */
import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { AVATAR_CSS, getAvatarPx } from "../../lib/ui-styles";

const __dirname = dirname(fileURLToPath(import.meta.url));
const src = resolve(__dirname, "../..");
const globalsCss = readFileSync(resolve(src, "styles/globals.css"), "utf8");

const cssKnob = (name: string): number => {
  const match = globalsCss.match(new RegExp(`--${name}:\\s*([\\d.]+)px`));
  expect(match, `--${name} is not declared in globals.css`).not.toBeNull();
  return parseFloat(match![1]);
};

describe("avatar token", () => {
  it("is a CSS knob", () => {
    expect(AVATAR_CSS).toBe("var(--avatar-size)");
    expect(cssKnob("avatar-size")).toBeGreaterThan(0);
  });

  it("gives the px arithmetic a usable number without a stylesheet", () => {
    // An avatar stack's tile math and a glyph scaled to its face need px, not
    // a CSS length, so they ask `getAvatarPx()` — which reads the knob and
    // falls back only when there is no stylesheet at all (this environment).
    expect(Number.isInteger(getAvatarPx())).toBe(true);
    expect(getAvatarPx()).toBeGreaterThan(0);
  });

  it("is the only avatar size a chat surface uses", () => {
    const offenders = readdirSync(resolve(__dirname, "..", "chat"))
      .filter((f) => f.endsWith(".tsx") && !f.includes(".test."))
      .filter((f) => {
        const body = readFileSync(resolve(__dirname, "..", "chat", f), "utf8");
        return (
          body.includes("size={40}") ||
          body.includes(" ml-12") ||
          body.includes('"w-10 shrink-0')
        );
      });
    expect(offenders).toEqual([]);
  });

  it("is the only avatar size the sidebar lists use", () => {
    // The account row used to be its own 26. It is the reader's own face, one
    // row below the bots' faces — it has no reason to be a different size.
    for (const file of [
      "components/agent-list/AgentList.tsx",
      "components/user-list/UserList.tsx",
    ]) {
      const body = readFileSync(resolve(src, file), "utf8");
      const literal = body.match(/<UserAvatar[\s\S]{0,400}?size=\{(\d+)\}/);
      expect(literal, `${file}: no literal-size UserAvatar expected`).toBeNull();
      expect(body).toContain("AVATAR_CSS");
    }
  });
});
