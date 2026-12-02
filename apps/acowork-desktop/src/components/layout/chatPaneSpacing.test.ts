import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { CHROME_WIDTH } from "./panelClamp";

const src = (path: string) => readFileSync(resolve(__dirname, "..", "..", path), "utf8");

describe("chat pane spacing", () => {
  it("keeps 4px gaps, 4px resize targets and matching viewport accounting", () => {
    const layout = src("components/layout/AppLayout.tsx");
    expect(layout.match(/group relative z-10 w-1 shrink-0 cursor-col-resize/g)).toHaveLength(2);
    expect(layout.match(/absolute inset-y-0 left-0 w-1 group-hover/g)).toHaveLength(2);
    for (const file of ["right-panel/RightPanel.tsx", "chat/GroupMembersPanel.tsx", "chat/UserGroupMembersPanel.tsx"]) {
      const panel = src(`components/${file}`);
      expect(panel).toContain("ml-1");
      expect(panel).toContain("-left-1 top-0 bottom-0");
      expect(panel).toContain("w-1 cursor-col-resize");
    }
    expect(CHROME_WIDTH).toBe(48 + 40 + 4 + 4 + 4);  });

  it("gives every capsule the same outline, chat included", () => {
    // The chat row used to carry a chat-only darker outline
    // (`hsl(0 0% 75%)`) while pm / docs / apps wore the pack's own
    // `--color-border-outer`. Switching views therefore shifted the whole
    // right-hand layout by the frame's extra weight. One outline for every
    // capsule in the app — so the chat row needs NO pack-specific rule at
    // all, and the rule that used to live here is gone.
    const css = src("styles/themes/default.css");
    expect(css).not.toContain("chat-pane-row");
    expect(css).not.toContain("border-color: hsl(0 0% 75%)");
    expect(css).not.toContain("right-drawer > .relative");
    // …and the row marker itself is gone — nothing selects on it any more.
    expect(src("components/layout/AppLayout.tsx")).not.toContain("chat-pane-row");
  });
});
