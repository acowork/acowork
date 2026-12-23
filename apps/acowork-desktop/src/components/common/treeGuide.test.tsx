/**
 * The tree guide lines are one component, and the docs tree uses it.
 *
 * The report: hierarchy in the sidebar was indent only. The doc tree drew a
 * single rail under a *library* and nothing under a directory, so a folder
 * three levels down looked like a folder one level down, and the one rail it
 * did have was `bg-border-strong` — a structural hairline at the contrast of a
 * control border, which read as chrome.
 *
 * The contract:
 *   1. One vocabulary (`treeGuide.tsx`), faint by construction: the weakest
 *      hairline token, never `border-strong`, never an accent.
 *   2. The doc tree routes every level through it — library subtree included,
 *      no hand-rolled rail left behind.
 */
import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { render } from "@testing-library/react";
import {
  SIDE_GUIDE_BANNER,
  SIDE_GUIDE_ROW,
  SIDE_GUIDE_ROW_PAD_CN,
  SIDE_GUIDE_ROW_SUB,
  SIDE_GUIDE_ROW_SUB_PAD_CN,
  TREE_GUIDE_LINE_CN,
  TREE_GUIDE_NEST_CN,
  TREE_GUIDE_NEST_SUB_CN,
  TreeGuideBranch,
  TreeGuideGroup,
} from "./treeGuide";
import { SidebarEntityRow } from "./SidebarEntityRow";

const __dirname = dirname(fileURLToPath(import.meta.url));
const read = (rel: string) => readFileSync(resolve(__dirname, rel), "utf8");

const DOC_TREE = read("../../views/doc/DocTreeSidebar.tsx");
const AGENT_LIST = read("../../components/agent-list/AgentList.tsx");
const APPS = read("../../components/agent-list/AppsTreeLeaves.tsx");

describe("tree guide", () => {
  it("paints with the faintest hairline token", () => {
    // The whole point of the downgrade: a guide that competes with the text it
    // explains is the failure. `border-divider`, not `border-strong`.
    expect(TREE_GUIDE_LINE_CN).toContain("--color-border-divider");
    expect(TREE_GUIDE_LINE_CN).not.toContain("border-strong");
    expect(TREE_GUIDE_LINE_CN).not.toContain("accent");
  });

  it("takes part in no layout", () => {
    // Indent stays `rowIndent`'s business: an absolutely positioned rail and
    // elbow cannot steal name width in a 240px panel.
    const { container } = render(
      <div>
        <TreeGuideGroup railX={12}>
          <TreeGuideBranch from={12} to={18} />
        </TreeGuideGroup>
      </div>,
    );
    const rail = container.querySelector("[role='group'] > span");
    expect(rail?.getAttribute("class")).toContain("absolute");
    expect(rail?.getAttribute("style")).toContain("left: 12px");
    const elbow = container.querySelector("svg");
    expect(elbow?.getAttribute("class")).toContain("absolute");
  });

  it("draws nothing where the elbow has no room", () => {
    // A 6px gap is the narrowest the tree produces; below the corner radius
    // the elbow would smear into a dot, so it is omitted instead.
    const { container } = render(
      <div className="relative">
        <TreeGuideBranch from={12} to={13} />
      </div>,
    );
    expect(container.querySelector("svg")).toBeNull();
  });

  it("the LEFT tree guides every nest level", () => {
    // The complaint: the doc tree got rails and the sidebar did not, so the
    // left column still read as a flat list of same-column glyphs.
    const agentList = read("../agent-list/AgentList.tsx");
    const userList = read("../user-list/UserList.tsx");
    for (const src of [agentList, userList]) {
      // Every nesting is guided — under an L1 header, or under a banner — and
      // only while the sidebar is expanded (the 64px rail has no hierarchy).
      expect(src).toMatch(/cn\(TREE_NEST_CN, (!isCollapsed && )?TREE_GUIDE_NEST(_SUB)?_CN\)/);
    }
    expect(agentList).toContain("SIDE_GUIDE_BANNER");
    expect(agentList).toContain("SIDE_GUIDE_ROW");
    expect(agentList).toContain("SIDE_GUIDE_ROW_SUB");
    expect(userList).toContain("SIDE_GUIDE_BANNER");
    // The rail runs down the PARENT's glyph edge, not the gutter: a line
    // floating left of everything connects to nothing (the second complaint).
    //   L1 header = px-3 (12) + a 14px glyph centred in the 26px slot -> 18
    //   banner    = px-2  (8) + the same centring                     -> 14
    expect(TREE_GUIDE_NEST_CN).toContain("before:left-[18px]");
    expect(TREE_GUIDE_NEST_SUB_CN).toContain("before:left-[14px]");
    // A child row starts 12px inside its nest box, so `from` is the rail less
    // 12 — never negative, and every elbow is wide enough to draw its corner.
    expect(SIDE_GUIDE_BANNER).toEqual({ from: 6, to: 14 });
    expect(SIDE_GUIDE_ROW).toEqual({ from: 6, to: 16 });
    expect(SIDE_GUIDE_ROW_SUB).toEqual({ from: 2, to: 12 });
    for (const g of [SIDE_GUIDE_BANNER, SIDE_GUIDE_ROW, SIDE_GUIDE_ROW_SUB]) {
      expect(g.from).toBeGreaterThanOrEqual(0);
      expect(g.to - g.from).toBeGreaterThan(4);
    }
    // The elbow only reads if the row's mark is NOT flush on the rail: at the
    // default `px-2` an avatar starts 2px off the line, so the guide grazed the
    // tile and the connector vanished (the complaint). Each guided row carries
    // the pad that puts its mark 10px from the rail.
    expect(SIDE_GUIDE_ROW_PAD_CN).toBe("pl-4");
    expect(SIDE_GUIDE_ROW_SUB_PAD_CN).toBe("pl-3");
    expect(agentList).toContain("SIDE_GUIDE_ROW_PAD_CN");
    expect(agentList).toContain("SIDE_GUIDE_ROW_SUB_PAD_CN");
    expect(userList).toContain("SIDE_GUIDE_ROW_SUB_PAD_CN");
    // The 64px rail has no hierarchy to draw, so nothing is guided there.
    expect(agentList).toContain("!isCollapsed && TREE_GUIDE_NEST_CN");
    expect(agentList).toContain("guide={isCollapsed ? undefined : SIDE_GUIDE_ROW_SUB}");
  });

  it("an entity row paints its elbow when guided", () => {
    const { container } = render(
      <div className="relative">
        <SidebarEntityRow avatar={<span />} title="Group" guide={SIDE_GUIDE_ROW_SUB} />
      </div>,
    );
    const elbow = container.querySelector("svg");
    expect(elbow).not.toBeNull();
    // 12 - 2 = 10px of run, ending at the padded avatar edge.
    expect(elbow?.getAttribute("width")).toBe("10");
    expect(elbow?.getAttribute("class")).toContain("absolute");
  });

  it("the doc tree uses the shared component at every level", () => {
    expect(DOC_TREE).toContain("TreeGuideGroup");
    expect(DOC_TREE).toContain("TreeGuideBranch");
    // The library-only rail is gone: no hand-rolled `w-0.5` hairline left.
    expect(DOC_TREE).not.toContain("top-1 w-0.5 rounded-full");
    // Rail + branch must be driven by depth, not by one literal for libraries.
    expect(DOC_TREE).toMatch(/railX\(depth \+ 1\)/);
    expect(DOC_TREE).toMatch(/railX\(1\)/);
  });

  it("the embedded doc tree and Apps leaves join the sidebar rail", () => {
    // Docs: the L1 nest paints the rail, and only a tree embedded under it
    // elbows into it — the standalone panel has nothing above its libraries.
    expect(AGENT_LIST).toMatch(
      /TREE_GUIDE_NEST_CN\)\}[\s\S]{0,40}tree-docs-nest/,
    );
    expect(DOC_TREE).toMatch(/<DocsGuidedContext.Provider value={embedded}>/);
    expect(DOC_TREE).toMatch(/guide={guided \? \{ from: 2, to: LIBRARY_MARK_X \}/);
    // The library's subtree rail is the library's own mark edge, not +4.
    expect(DOC_TREE).toMatch(/depth === 1 \? LIBRARY_MARK_X/);
    // Apps: same rail, same 10px turn, and the row that owns it is pl-4.
    expect(APPS).toMatch(/className={cn\(TREE_NEST_CN, TREE_GUIDE_NEST_CN\)}/);
    expect(APPS).toMatch(/guide={SIDE_GUIDE_ROW}/);
    expect(APPS).toMatch(/className={SIDE_GUIDE_ROW_PAD_CN}/);
  });
});
