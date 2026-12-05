/**
 * clean-style UI type scale — four absolute steps off `--ui-font-size`.
 *
 * Chrome (L1 / Settings nav) must not drift above Body; Settings / Search /
 * Create dialogs must consume the shared tokens instead of ad-hoc px.
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const root = resolve(__dirname, "..");
const read = (rel: string) => readFileSync(resolve(root, rel), "utf8");

describe("UI text scale tokens", () => {
  it("declares chrome between list (12) and body (14)", () => {
    const css = read("styles/globals.css");
    expect(css).toMatch(/--ui-text-chrome:\s*calc\(var\(--ui-font-size/);
    expect(css).toMatch(/--ui-text-size:\s*calc\(var\(--ui-font-size/);
    expect(css).toMatch(/--ui-text-meta:\s*calc\(var\(--ui-font-size/);
  });

  it("Settings dialog nav matches left-tree chrome", () => {
    const settings = read("components/settings/SettingsPage.tsx");
    const tree = read("components/agent-list/AgentList.tsx");
    expect(settings).toContain("text-[length:var(--ui-text-chrome)]");
    expect(settings).not.toMatch(/text-\[13\.5px\]/);
    expect(tree).toContain("text-[length:var(--ui-text-chrome)]");
    expect(tree).not.toMatch(/TreeSectionHeader[\s\S]{0,400}text-\[12\.5px\]/);
  });

  it("Settings rows / palette use body + size tokens, not 15px", () => {
    const section = read("components/settings/SettingsSection.tsx");
    const palette = read("components/layout/UnifiedCommandPalette.tsx");
    expect(section).toContain("text-[length:var(--ui-text-size)]");
    expect(palette).toContain("text-[length:var(--ui-font-size)]");
    expect(palette).not.toMatch(/text-\[15px\]/);
    expect(palette).not.toMatch(/text-\[14px\]/);
  });

  it("right-rail rows share ONE ladder: name 12 / meta 10", () => {
    // The rail is a narrow list rail, not a prose surface: a row name at the
    // body step (14) read as oversized next to the MCP rows, and the MCP
    // rows at 11px read as unreadably small. Every row type in the rail
    // now uses the SAME absolute steps — name `--ui-text-size` (12),
    // secondary line `--ui-text-meta` (10) — the steps the sidebar /
    // doc / pm lists already use.
    const section = read("components/settings/SettingsSection.tsx");
    const expandable = read("components/common/list/ExpandableRow.tsx");
    const tools = read("components/right-panel/ToolsCards.tsx");
    // No body step in the rail: the 14px row name was the outlier.
    expect(section).not.toContain("text-[length:var(--ui-font-size)]");
    expect(expandable).not.toContain("text-11");
    expect(expandable).not.toMatch(/text-9\b/);
    expect(tools).not.toMatch(/text-11\b/);
    expect(tools).not.toMatch(/text-9\b/);
    // The name / meta steps.
    expect(expandable).toContain("text-[length:var(--ui-text-size)]");
    expect(expandable).toContain("text-[length:var(--ui-text-meta)]");
    expect(tools).toContain("text-[length:var(--ui-text-size)]");
    expect(tools).toContain("text-[length:var(--ui-text-meta)]");
  });
});
