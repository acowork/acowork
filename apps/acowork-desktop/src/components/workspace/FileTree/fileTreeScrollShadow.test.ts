/**
 * Source guard: the workspace tree's scroll shadow sits on the tree's edge.
 *
 * The panel-level scroll shadow lives at the top of a tab's content box, which
 * is the right place only when the tab's scroller IS that box. The workspace
 * tab's scroller is the file tree, which starts below the source switcher, the
 * workspace header and the search block — there the panel-level shadow floated
 * above the whole header stack instead of on the seam under the search block.
 *
 * Source scanning, not a render: jsdom computes no layout, and both components
 * are already too heavy to mount for a class name (same reasoning as
 * `filePaneWidth.test.ts`).
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));

const read = (rel: string) => readFileSync(resolve(__dirname, "..", "..", "..", rel), "utf8");

const SHADOW_CN =
  'className="pointer-events-none absolute inset-x-0 top-0 z-10 h-2 bg-linear-to-b from-black/3 to-transparent dark:from-black/40"';

describe("the workspace tree's scroll shadow", () => {
  it("is drawn by the tree, at the tree's own top edge", () => {
    const src = read("components/workspace/FileTree/FileTree.tsx");
    expect(src).toContain("onViewportScroll={(e) => setScrolled(e.currentTarget.scrollTop > 0)}");
    expect(src).toContain(SHADOW_CN);
    expect(src).toMatch(/\{scrolled && \(/);
  });

  it("is not also drawn at the panel's top for the workspace tab", () => {
    const src = read("components/right-panel/RightPanel.tsx");
    expect(src).toContain('{rightPanelScrolled && tab !== "workspace" && (');
  });
});
