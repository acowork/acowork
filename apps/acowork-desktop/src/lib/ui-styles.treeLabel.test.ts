/**
 * The left tree's truncated labels must not clip their descenders.
 *
 * The bug: the L1 section headers and the L2 group banners were
 * `truncate leading-none`. `truncate` is `overflow:hidden`, and
 * `line-height:1` makes the line box exactly one font-size tall while the
 * glyphs' ascent+descent need ~1.25em — so `g` / `j` / `p` / `y` spilled out
 * of the box and the overflow was clipped. The letters looked chopped at the
 * bottom.
 *
 * The contract: one shared token, and NO tree label pairs `truncate` with
 * `leading-none`.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { TREE_LABEL_CN } from "./ui-styles";

const __dirname = dirname(fileURLToPath(import.meta.url));
const read = (rel: string) => readFileSync(resolve(__dirname, rel), "utf8");

const SOURCES = [
  read("../components/agent-list/AgentList.tsx"),
  read("../components/user-list/UserList.tsx"),
];

describe("tree label token", () => {
  it("truncates without a line-height that clips descenders", () => {
    expect(TREE_LABEL_CN).toContain("truncate");
    expect(TREE_LABEL_CN).not.toContain("leading-none");
    // A line box that can hold ascent+descent (~1.25em) — `leading-normal`
    // (1.5) does; `leading-none` (1) does not.
    expect(TREE_LABEL_CN).toContain("leading-normal");
  });

  it("no tree label pairs truncate with leading-none", () => {
    for (const src of SOURCES) {
      expect(src).not.toMatch(/truncate[^"']*leading-none/);
      expect(src).not.toMatch(/leading-none[^"']*truncate/);
    }
  });

  it("the tree labels go through the shared token", () => {
    expect(SOURCES[0]).toContain("TREE_LABEL_CN");
    expect(SOURCES[1]).toContain("TREE_LABEL_CN");
  });
});
