/**
 * The control-radius knob must round every control by default and exclude
 * only the surfaces that cannot be capsules — one centralized rule.
 *
 * Why this file exists:
 *   Settings → Appearance → control radius toggles between small radii
 *   (Rounded) and the chat composer's capsule (radius = half the control
 *   height). Two wrong polarities were tried and both regressed:
 *     - a blanket `button` rule with NO exclusions pill-ified list rows,
 *       sidebar entity rows, menu options and extension cards — multi-line
 *       selection bars came back as leaf shapes;
 *     - an allowlist (fields + tones + a marker worn by every control)
 *       silently squared off every control that forgot its marker — the
 *       user's buttons, inputs and dropdowns went rectangular.
 *   The contract is therefore blanket + exclusion: the rule hits every
 *   interactive element, and the ROW vocabulary itself carries the
 *   `list-row` exclusion marker (LIST_ROW_CLASS in lib/ui-styles.ts,
 *   baked into the listRow* fills, sidebarRowCn and dropdown items), with
 *   role="option"/menuitem/treeitem as a structural safety net.
 *
 * What this pins:
 *   1. globals.css: `--radius-pill` token; exactly one `radius-pill`
 *      rule; it includes input/textarea/select/button and the
 *      `.control-surface` marker (segmented frames), and excludes the
 *      row marker + option roles + native widget types + Monaco.
 *   2. The exclusion marker rides the row vocabulary and is absent from
 *      the control vocabulary — especially the open dropdown trigger,
 *      which shares the selected-row tint but must stay a capsule.
 *   3. The shared radius tokens are not overridden on :root (dialogs /
 *      cards / menus would all inherit a capsule).
 *   4. settingsStore owns the class toggle and persists the setting.
 *
 * Why source scanning: jsdom resolves no cascade and computes no
 * geometry, so the declaration text IS the spec — same approach as
 * globalFontSize.test.ts.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const read = (...rel: string[]) =>
  readFileSync(resolve(__dirname, "..", ...rel), "utf8");
const css = read("styles", "globals.css");
const store = read("stores", "settingsStore.ts");
const uiStyles = read("lib", "ui-styles.ts");
const dropdownTheme = read("components", "common", "dropdownTheme.ts");

const rule = () => {
  const block = css.match(/:root\.radius-pill\s+([\s\S]*?)\{([^}]*)\}/);
  expect(block, "no radius-pill rule").not.toBeNull();
  return block!;
};

describe("control radius pill mode", () => {
  it("declares --radius-pill as the capsule token", () => {
    const m = css.match(/--radius-pill:\s*([^;]+);/);
    expect(m, "--radius-pill is not declared").not.toBeNull();
    expect(m![1].trim()).toBe("9999px");
  });

  it("has exactly two radius-pill rules: the pill rule and the image guard", () => {
    const rules = css.match(/:root\.radius-pill/g) ?? [];
    // One rule sets the pill radius; one guard keeps image tiles square.
    // A third one would mean the vocabulary forked again.
    expect(rules.length, "the pill mode must be one rule plus one image guard").toBe(
      2,
    );
  });

  it("rounds every interactive element by default", () => {
    const sel = rule()[1];
    for (const el of ["input", "select", "button"]) {
      expect(sel, `:is() must include ${el}`).toMatch(
        new RegExp(`:is\\([^)]*\\b${el}\\b`),
      );
    }
    // Multi-line fields are excluded: a half-height radius on a tall
    // textarea is a stadium shape (the Edit-task Description, Remark).
    expect(sel, ":is() must NOT include textarea").not.toMatch(
      /:is\([^)]*\btextarea\b/,
    );
    // Non-interactive chrome that must stay concentric with its pill
    // children (segmented frames) opts in with the marker.
    expect(sel).toContain(".control-surface");
    // Surfaces that follow the setting without being controls (the
    // sidebar group bands) opt in with their own marker.
    expect(sel).toContain(".radius-follow");
  });

  it("excludes the row vocabulary and native widget geometry", () => {
    const sel = rule()[1];
    const notBlock = sel.slice(sel.indexOf(":not("));
    for (const ex of [
      "textarea",
      ".list-row",
      ".fixed-radius",
      ".flat-surface",
      '[role="option"]',
      '[role="menuitem"]',
      '[role="menuitemradio"]',
      '[role="treeitem"]',
      '[type="checkbox"]',
      '[type="radio"]',
      ".monaco-editor",
    ]) {
      expect(notBlock, `:not() must exclude ${ex}`).toContain(ex);
    }
  });

  it("bakes the exclusion marker into the row vocabulary", () => {
    // The fills every row composes — the marker rides them, so marking
    // the ~30 row surfaces happens in one file.
    for (const name of [
      "listRowHover",
      "listRowHoverInset",
      "listRowSelected",
      "listRowSelectedInset",
    ]) {
      expect(uiStyles, `${name} must wear the marker`).toMatch(
        new RegExp(`export const ${name} =[\\s\\S]{0,220}?\\$\\{LIST_ROW_CLASS\\}`),
      );
    }
    expect(uiStyles).toMatch(/export const sidebarRowCn =\s*"list-row /);
    expect(dropdownTheme).toMatch(/DROPDOWN_ITEM_CLASS =\s*`\$\{LIST_ROW_CLASS\}/);
  });

  it("keeps the marker out of the control vocabulary", () => {
    // The open dropdown trigger shares the selected-row wash; wearing
    // the marker would square it while closed it is a capsule.
    expect(uiStyles).toMatch(
      /export const listRowSelectedTint =\s*\n?\s*"bg-\[var\(--color-accent\)\]\/15/,
    );
    const trigger = dropdownTheme.match(/DROPDOWN_TRIGGER_ACTIVE_CLASS = cn\(([^)]*)\)/)![1];
    expect(trigger).toContain("listRowSelectedTint");
    expect(trigger).not.toContain("listRowSelected,");
    // Buttons/fields must never wear the row exclusion.
    for (const token of ["toolbarButton", "dialogButton", "cardButton"]) {
      const decl = uiStyles.match(new RegExp(`export const ${token}\\w* =[^;]+;`, "g")) ?? [];
      for (const d of decl) expect(d).not.toContain("LIST_ROW_CLASS");
    }
  });

  it("does not round the shared radius tokens on :root", () => {
    // The leaf-shape regression on surfaces: overriding --radius-md
    // globally would pill-ify dialogs, cards and menus.
    const rootBlock = css.match(/:root \{([\s\S]*?)\n\}/);
    expect(rootBlock, "no :root block").not.toBeNull();
    expect(rootBlock![1]).not.toMatch(/--radius(-sm|-md)?:\s*9999px/);
  });

  it("keeps image tiles and file banners at their own shape", () => {
    // A thumbnail is a tile and a deliverable banner is a rectangle — the
    // pill rule must not turn them into a circle / a stadium.
    const notBlock = rule()[1].slice(rule()[1].indexOf(":not("));
    expect(notBlock).toContain(".fixed-radius");
    // Belt and braces: an unmarked button wrapping an <img> keeps the
    // content's shape too.
    const hasImg = css.match(/:root\.radius-pill[\s\S]*?:has\([\s\S]*?\)\s*\{[^}]*\}/);
    expect(hasImg, "the :has(> img) guard is missing").not.toBeNull();
    expect(hasImg![0]).toContain("> img");
    // The marker is on the surfaces that own their shape.
    for (const rel of [
      ["components", "chat", "ChatDeliverablesRow.tsx"],
      ["components", "chat", "ChatAttachmentChip.tsx"],
      ["components", "chat", "AttachmentChipRow.tsx"],
    ]) {
      expect(read(...rel), `${rel.join("/")} must keep its own shape`).toContain(
        "fixed-radius",
      );
    }
    // A section header is not a control: the todo banner and the card
    // title bar keep their square seam with the body below.
    expect(read("lib", "ui-styles.ts")).toMatch(
      /chatCardTitleBarBase = \(border: string\) =>\s*\n?\s*`fixed-radius /,
    );
    expect(read("components", "chat", "ChatPanel.tsx")).toContain(
      '"fixed-radius flex items-center w-full px-2.5 py-1.5',
    );
  });

  it("is applied and persisted by the settings store", () => {
    expect(store).toContain('classList.toggle("radius-pill"');
    expect(store).toContain('STORAGE_KEY_CONTROL_RADIUS = "acowork-control-radius"');
    // Boot and account-switch rehydrate must both call the applier.
    expect(store.match(/applyControlRadius\(/g)!.length).toBeGreaterThanOrEqual(3);
  });
});
