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
    expect(section).toContain("text-[length:var(--ui-font-size)]");
    expect(section).toContain("text-[length:var(--ui-text-size)]");
    expect(palette).toContain("text-[length:var(--ui-font-size)]");
    expect(palette).not.toMatch(/text-\[15px\]/);
    expect(palette).not.toMatch(/text-\[14px\]/);
  });
});
