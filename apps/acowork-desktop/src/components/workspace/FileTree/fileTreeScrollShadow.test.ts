/**
 * Source guard: the workspace tree's scroll shadow sits on the tree's edge, and
 * every scroll root draws the SAME shadow.
 *
 * The panel-level scroll shadow lives at the top of a tab's content box, which
 * is the right place only when the tab's scroller IS that box. The workspace
 * tab's scroller is the file tree, which starts below the source switcher, the
 * workspace header and the search block — there the panel-level shadow floated
 * above the whole header stack instead of on the seam under the search block.
 *
 * The class string used to be pasted into three components (chat transcript,
 * right panel, file tree) and drifted, so the look now has one owner,
 * `components/common/ScrollEdgeShadow.tsx`, and the three sites render it. Both
 * halves are asserted: the tree renders the shared component where its own top
 * edge is, and none of the three re-copies the class string.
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

const SHARED = "components/common/ScrollEdgeShadow.tsx";
const SCROLL_ROOTS = [
  "components/chat/ChatPanel.tsx",
  // The other two transcript surfaces: the pinned Chat tab and a group chat.
  // They were the two that had no shadow at all — the seam under the tab strip
  // looked lifted on an exec session and flat everywhere else.
  "components/chat/AgentChatView.tsx",
  "components/chat/GroupChatPanel.tsx",
  "components/right-panel/RightPanel.tsx",
  "components/workspace/FileTree/FileTree.tsx",
];

/** The one place the shadow's look is defined. */
const SHADOW_CLASS =
  "pointer-events-none absolute inset-x-0 top-0 z-10 h-2 bg-linear-to-b from-scroll-shadow to-transparent";

describe("the workspace tree's scroll shadow", () => {
  it("is drawn by the tree, at the tree's own top edge", () => {
    const src = read("components/workspace/FileTree/FileTree.tsx");
    expect(src).toContain("onViewportScroll={(e) => setScrolled(e.currentTarget.scrollTop > SCROLL_EDGE_SHADOW_THRESHOLD_PX)}");
    expect(src).toContain("{scrolled && <ScrollEdgeShadow />}");
  });

  it("is not also drawn at the panel's top for the workspace tab", () => {
    const src = read("components/right-panel/RightPanel.tsx");
    expect(src).toContain('{rightPanelScrolled && tab !== "workspace" && <ScrollEdgeShadow />}');
  });

  it("has one definition, and no scroll root re-copies the class string", () => {
    expect(read(SHARED)).toContain(SHADOW_CLASS);
    for (const rel of SCROLL_ROOTS) {
      expect(read(rel), `${rel} re-copies the shadow class`).not.toContain(SHADOW_CLASS);
      expect(read(rel), `${rel} does not render the shared shadow`).toContain("<ScrollEdgeShadow />");
    }
  });

  it("uses one dead-zone threshold for all of them", () => {
    expect(read(SHARED)).toContain("export const SCROLL_EDGE_SHADOW_THRESHOLD_PX = 4;");
    for (const rel of SCROLL_ROOTS) {
      expect(read(rel), `${rel} does not use the shared threshold`).toContain("SCROLL_EDGE_SHADOW_THRESHOLD_PX");
    }
  });
});
