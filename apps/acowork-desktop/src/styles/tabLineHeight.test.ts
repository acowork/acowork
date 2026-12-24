/**
 * Tab labels must not clip their descenders.
 *
 * The bug: `--tab-line-height` was a fixed `1rem` while `--tab-font-size` is
 * `em` (it grows with the user's `--ui-font-size`). Once the UI font was
 * scaled past 1rem the line box fell below the glyphs' ascent+descent
 * (~1.25em), and `truncate` (overflow:hidden) cut the descenders off
 * `g` / `j` / `p` / `y`.
 *
 * The contract: the line height is a RATIO of the tab font (`em`), and every
 * call site sets the font and the line height on the SAME element — otherwise
 * the `em` would resolve against a different font size.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const root = resolve(__dirname, "..");
const read = (rel: string) => readFileSync(resolve(root, rel), "utf8");

const CSS = read("styles/globals.css");

/** Every source file that renders a tab label. */
const TAB_LABEL_SOURCES = [
  "components/chat/SessionTabBar.tsx",
  "components/chat/UserGroupMembersPanel.tsx",
  "components/chat/GroupMembersPanel.tsx",
  "components/layout/GlobalWorkbenchTabBar.tsx",
  "components/doc/DocsTabBar.tsx",
  "components/apps/AppsTabBar.tsx",
  "components/editor/FileEditorPanel.tsx",
].map(read);

describe("tab line height", () => {
  it("scales with the tab font instead of being a fixed rem", () => {
    const decl = /--tab-line-height:\s*([^;]+);/.exec(CSS);
    expect(decl).not.toBeNull();
    expect(decl![1]).toMatch(/em/);
    expect(decl![1]).not.toMatch(/rem/);
  });

  it("every tab label sets the font and the line height on one element", () => {
    const sites = TAB_LABEL_SOURCES.flatMap((src) =>
      [...src.matchAll(/"[^"]*leading-\[var\(--tab-line-height\)\][^"]*"/g)].map(
        (m) => m[0],
      ),
    );
    expect(sites.length).toBeGreaterThan(0);
    for (const site of sites) {
      expect(site).toContain("text-[length:var(--tab-font-size)]");
    }
  });
});
