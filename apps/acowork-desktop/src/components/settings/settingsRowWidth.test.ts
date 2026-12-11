/**
 * Settings ▸ Appearance + Settings ▸ LSP — the rows must FIT their column.
 *
 * Why this file exists: two rows overflowed the settings column and were
 * clipped instead of wrapping.
 *   - the theme-pack row asked for ONE line (`noWrap`) with eight packs in
 *     a ~540px column: the last pack was cut off and a label broke
 *     mid-word;
 *   - the accent swatches used a FIXED column count (12) that was a guess
 *     about the host's width — when the column was narrower, the grid
 *     overflowed and its last swatch was clipped;
 *   - the LSP server card put its action cluster in ListRow's `trailing`
 *     slot: a `shrink-0` cluster that wide squeezed the content column to
 *     ~200px, so the description clipped and the "install hint" label broke
 *     mid-word.
 *
 * Why source scanning: jsdom resolves no cascade and computes no geometry,
 * so the declaration text IS the spec — same approach as
 * styles/controlRadius.test.ts.
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const read = (...rel: string[]) =>
  readFileSync(resolve(__dirname, "..", "..", ...rel), "utf8");

describe("settings rows fit their column", () => {
  it("the theme-pack row wraps and its labels never break", () => {
    const page = read("components", "settings", "SettingsPage.tsx");
    const group = read("components", "common", "RadioGroup.tsx");
    // The pack picker may wrap — eight packs do not fit on one line.
    const packGroup = page.slice(
      page.indexOf('name="themePack"'),
      page.indexOf('name="themePack"') + 400,
    );
    expect(packGroup).not.toContain("noWrap");
    // A label that breaks mid-word is worse than a wrapped row, and a
    // squeezed label overflows its box and gets clipped — so the option
    // keeps its own width and the ROW wraps.
    expect(group).toContain("whitespace-nowrap");
    expect(group).toContain("shrink-0");
  });

  it("the accent swatch grid fits the column it is given", () => {
    const swatches = read("components", "common", "AccentSwatches.tsx");
    // `auto-fit` adapts to the host's width; a fixed column count is a
    // guess that overflows as soon as the column is narrower.
    expect(swatches).toContain("grid-cols-[repeat(auto-fit,minmax(2rem,1fr))]");
    expect(swatches).not.toContain("grid-cols-12");
    expect(swatches).not.toContain("grid-cols-6");
  });

  it("a SettingsRow never squeezes its title under a long value", () => {
    const section = read("components", "settings", "SettingsSection.tsx");
    const row = section.slice(section.indexOf("export function SettingsRow"));
    const titleSlot = row.slice(0, row.indexOf("{control ? ("));
    // `min-w-0 flex-1` on the title collapsed it to ~0 under a long value and
    // its one-word text overflowed on top of that value (Bot Setup ▸ Details:
    // "Description" printed across the description, "Install Path" across the
    // path). The title now keeps its width, the value column wraps instead.
    expect(titleSlot).not.toContain("flex-1");
    expect(titleSlot).toContain("controlGrow ? \"min-w-0 shrink\" : \"shrink-0\"");
    expect(row).toContain("flex min-w-0 flex-1 justify-end");
  });

  it("the LSP server card gives its content the full width", () => {
    const lsp = read("components", "harness", "LspTab.tsx");
    const card = lsp.slice(lsp.indexOf("lsp-row-"));
    // The action cluster lives in the row, not in a `shrink-0` trailing
    // slot that squeezes the content column.
    expect(card.slice(0, 400)).not.toContain("trailing=");
    expect(card).toContain("ml-auto flex flex-wrap items-center gap-1.5");
    // The two inline labels keep their width; the command wraps in its chip.
    expect(card).toContain("shrink-0 whitespace-nowrap text-10");
    expect(card).toContain("whitespace-pre-wrap");
  });
});
