/**
 * The app's split geometry, asserted where it is actually decided.
 *
 * The chat row and the pm / doc / settings rows used to spell their split
 * out separately — `w-0.5` in AppLayout, `w-1` in SplitHandle, `ml-1` in
 * six panels — so the two families drifted 2px apart and switching views
 * moved the layout sideways. The values now live in `globals.css` and are
 * read through `layoutGeometry.ts`; this file checks that:
 *
 *   1. the stylesheet still declares the tokens the module reads,
 *   2. the module's JS fallbacks agree with the stylesheet (so the width
 *      math in panelClamp.ts cannot drift from the layout),
 *   3. every split consumer takes its geometry from the module instead of
 *      writing a literal of its own,
 *   4. the chat row's left column wears the same capsule frame as every
 *      other view's left column — the frame that used to appear and
 *      disappear when switching views.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  GEOMETRY_FALLBACK_PX,
  GEOMETRY_TOKENS,
  chromeWidth,
  paneGutterClass,
  paneResizeHandleClass,
  railWidthClass,
  splitHandleClass,
  splitHandleHitClass,
} from "./layoutGeometry";

const src = (path: string) => readFileSync(resolve(__dirname, "..", "..", path), "utf8");
const css = () => src("styles/globals.css");

describe("split geometry", () => {
  it("declares every token the module reads", () => {
    const sheet = css();
    for (const name of Object.values(GEOMETRY_TOKENS)) {
      expect(sheet, `--${name} must be declared in globals.css`).toMatch(
        new RegExp(`${name}:\\s*[^;]+;`),
      );
    }
  });

  it("keeps the JS fallbacks equal to the stylesheet", () => {
    const sheet = css();
    for (const [key, token] of Object.entries(GEOMETRY_TOKENS)) {
      const declared = sheet.match(new RegExp(`${token}:\\s*([0-9.]+)px`));
      expect(declared, `${token} must be a px value`).not.toBeNull();
      expect(Number.parseFloat(declared![1]), `${token} vs the JS fallback`).toBe(
        GEOMETRY_FALLBACK_PX[key as keyof typeof GEOMETRY_FALLBACK_PX],
      );
    }
  });

  it("drives the panes and the handles from the tokens", () => {
    expect(splitHandleClass).toContain("w-[var(--spacing-split-gap)]");
    expect(splitHandleHitClass).toContain("w-[var(--spacing-split-hit)]");
    expect(splitHandleHitClass).toContain("left-[var(--spacing-split-hit-offset)]");
    expect(paneGutterClass).toContain("ml-[var(--spacing-split-gap)]");
    expect(paneResizeHandleClass).toContain("left-[var(--spacing-split-hit-offset)]");
    expect(railWidthClass).toContain("w-[var(--spacing-rail)]");
  });

  it("spends the window chrome out of the same tokens", () => {
    // The ledger the overflow ladder spends: nav + rail + the three
    // capsule gaps (two split handles + the docked panel's gutter). It
    // used to be a hand-written 100 next to a hand-written 48 for the nav
    // clean-style: nav/rail tokens are 0 — chrome is only the three gaps.
    expect(chromeWidth()).toBe(
      GEOMETRY_FALLBACK_PX.nav + GEOMETRY_FALLBACK_PX.rail + 3 * GEOMETRY_FALLBACK_PX.gap,
    );
  });

  it("leaves no split consumer with a geometry literal of its own", () => {
    const consumers = [
      "components/layout/AppLayout.tsx",
      "components/common/SplitHandle.tsx",
      "components/right-panel/RightPanel.tsx",
      "components/chat/GroupMembersPanel.tsx",
      "components/chat/GroupTasksPanel.tsx",
      "components/chat/UserGroupMembersPanel.tsx",
      "views/pm/PmSettingsPanel.tsx",
      "views/doc/DocSettingsPanel.tsx",
    ];
    for (const file of consumers) {
      const text = src(file);
      expect(text, `${file} must import the shared geometry`).toContain("layoutGeometry");
      // A `w-1` / `w-0.5` / `ml-1` in these files would be a second copy
      // of the geometry — the exact drift this module exists to kill.
      expect(text, `${file} must not spell the split out again`).not.toMatch(
        /w-0\.5 shrink-0 cursor-col-resize|w-1 shrink-0 cursor-col-resize|:\s*"ml-1"|-left-1 top-0 bottom-0|bottom-0 -left-1 top-0/,
      );
    }
  });

  it("gives the chat row's left column the same frame as every other view", () => {
    const agentList = src("components/agent-list/AgentList.tsx");
    expect(agentList).toContain("CAPSULE_PANE_CN");
    // The chat column used to draw a right hairline only, so the frame
    // vanished when the user switched to pm / doc / settings.
    expect(agentList).not.toContain("border-agentlist-border");
  });

  it("gives every capsule the same outline, chat included", () => {
    // The chat row used to carry a chat-only darker outline
    // (`hsl(0 0% 75%)`) while pm / docs / apps wore the pack's own
    // `--color-border-outer`. Switching views therefore shifted the whole
    // right-hand layout by the frame's extra weight. One outline for every
    // capsule in the app — so the chat row needs NO pack-specific rule at
    // all, and the rule that used to live here is gone.
    const sheet = css();
    expect(sheet).not.toContain("chat-pane-row");
    expect(sheet).not.toContain("border-color: hsl(0 0% 75%)");
    expect(sheet).not.toContain("right-drawer > .relative");
    // …and the row marker itself is gone — nothing selects on it any more.
    expect(src("components/layout/AppLayout.tsx")).not.toContain("chat-pane-row");
  });
});
