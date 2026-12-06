/**
 * The button surface vocabulary is closed: `btn-solid` and `btn-accent`.
 *
 * Why this file exists:
 *   These classes replaced hand-rolled `bg-surface-hover` / `border-border-strong`
 *   button surfaces (globals.css "Button surface variants"), and the app
 *   settled on solid fills — a neutral tone for secondary actions and the
 *   accent fill for the one primary/confirm action in a dialog (including
 *   a destructive confirm like leave-group, which reuses the accent fill
 *   rather than a bespoke red tone). Two other variants had drifted in
 *   (`btn-outline`, `btn-option`); after the ProfileTab row switched to the
 *   standard trailing-action grammar they had zero callers, and their CSS
 *   was deleted.
 *
 *   The failure mode this pins is a third tone creeping back in at a new
 *   call site: nothing about `btn-outline` looked wrong in isolation, it
 *   just rendered a bordered ghost button next to a row of solid ones.
 *   That is a visual bug jsdom cannot see and no type error catches, so
 *   the spec is the class name itself.
 *
 *   Registering a tone here is the design decision; creeping one in at a
 *   call site without registering it is what this file refuses. An earlier
 *   `btn-danger` tone was removed by request — destructive confirms use the
 *   global accent fill for a consistent look, not a red-only tone.
 *
 * Why source scanning:
 *   Same reason as capsule.test.tsx / globalFontSize.test.ts — these are
 *   stylesheet and class-string contracts. Nothing renders them.
 *
 * What it deliberately does NOT police: which tone a given action picks.
 * Inline red text for destructive actions stays a per-component choice
 * (AccountMenu's 注销, ghost delete links); the rule is that a solid
 * button may only use a registered tone, not that everything destructive
 * must be red.
 */
import { readFileSync, readdirSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve, join } from "node:path";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(__dirname, "..", "..");
const css = readFileSync(resolve(__dirname, "globals.css"), "utf8");

/** The closed set. Adding a name here is the design decision — the test
 *  only exists to make sure the CSS and the call sites agree with it. */
const VARIANTS = ["btn-solid", "btn-accent"] as const;

/** Every `.tsx` under src/, minus tests. `py-[var(--ui-btn-py)]` contains
 *  `btn-py` as a substring but is not a variant, so match on word
 *  boundaries with a leading `-`/`\b` guard and an explicit trailing
 *  boundary — `btn-solidly` must not satisfy `btn-solid`. */
function sourceFiles(): string[] {
  const out: string[] = [];
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir)) {
      const p = join(dir, entry);
      if (statSync(p).isDirectory()) {
        walk(p);
      } else if (entry.endsWith(".tsx") && !entry.endsWith(".test.tsx")) {
        out.push(p);
      }
    }
  };
  walk(resolve(ROOT, "src"));
  return out;
}

/** Every `btn-*` token that looks like a class usage rather than a CSS
 *  custom property (`--ui-btn-py`, `--ui-btn-compact-py`). */
function usedVariants(): Map<string, string[]> {
  const found = new Map<string, string[]>();
  for (const file of sourceFiles()) {
    const rel = file.slice(ROOT.length + 1).replace(/\\/g, "/");
    const src = readFileSync(file, "utf8");
    // Skip comment bodies so this file's own prose (and the ProfileTab
    // note explaining what btn-outline WAS) cannot pin itself as a caller.
    const code = src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/[^\n]*/g, "");
    for (const m of code.matchAll(/(?<![\w-])(btn-[a-z0-9]+(?:-[a-z0-9]+)*)/g)) {
      const list = found.get(m[1]) ?? [];
      list.push(rel);
      found.set(m[1], list);
    }
  }
  return found;
}

describe("button surface variants", () => {
  it("every btn-* class used in src/ is a registered variant", () => {
    const unregistered: string[] = [];
    for (const [name, files] of usedVariants()) {
      if (!(VARIANTS as readonly string[]).includes(name)) {
        unregistered.push(`${name} — ${[...new Set(files)].join(", ")}`);
      }
    }
    expect(
      unregistered,
      `unregistered button variant(s). Add the tone to globals.css + ` +
        `VARIANTS here, or use ${VARIANTS.join(" / ")}.`,
    ).toEqual([]);
  });

  it("every registered variant is actually defined in globals.css", () => {
    for (const v of VARIANTS) {
      expect(css, `globals.css has no .${v} rule`).toMatch(
        new RegExp(`^\\.${v} \\{`, "m"),
      );
      // …and has a light + dark treatment, so no call site can ship a
      // tone that only exists in one mode.
      expect(css, `globals.css has no .dark .${v} rule`).toMatch(
        new RegExp(`^\\.dark \\.${v}(:hover)? \\{`, "m"),
      );
    }
  });

  it("registers no dead variant — a name with no caller is not a style", () => {
    const used = usedVariants();
    const dead = VARIANTS.filter((v) => !used.has(v));
    expect(
      dead,
      `dead CSS: ${dead.join(", ")} has no caller. Delete its rules.`,
    ).toEqual([]);
  });

  /**
   * Every `<button …>` opening tag in a source file.
   *
   * A naive `/<button[^>]*>/` stops at the first `>`, which is usually inside
   * `onClick={() => …}` — the className comes after it, so the scan would see
   * nothing and every outline would slip through (verified: the pin passed on
   * a reverted ghost button before this brace walk existed).
   */
  function buttonTags(src: string): string[] {
    const out: string[] = [];
    for (const m of src.matchAll(/<button\b/g)) {
      let i = m.index! + m[0].length;
      let depth = 0;
      let quote: string | null = null;
      for (; i < src.length; i++) {
        const ch = src[i];
        if (quote) {
          if (ch === quote && src[i - 1] !== "\\") quote = null;
          continue;
        }
        if (ch === '"' || ch === "'" || ch === "`") quote = ch;
        else if (ch === "{" || ch === "(" || ch === "[") depth++;
        else if (ch === "}" || ch === ")" || ch === "]") depth--;
        else if (ch === ">" && depth === 0) {
          i++;
          break;
        }
      }
      out.push(src.slice(m.index, i));
    }
    return out;
  }

  it("the apps surface paints solid buttons, never a hairline outline", () => {
    // The Apps workbench drifted the other way from ProfileTab: `Local .app`,
    // the detail page's Disable / Add to sidebar / Uninstall / Rollback and
    // the Back control were all `border border-border-divider` ghosts beside
    // an accent `Open app`, on a page whose every other surface paints a
    // solid fill. Row buttons are deliberately out of scope — a catalog row
    // IS a bordered card, its border is the card's edge, not a button
    // surface — which is why only the space-separated `border
    // border-border-divider` pair counts as an outline here (rows and card
    // frames use the single-token `border-border-divider`).
    const files = [
      "src/views/ExtensionsView.tsx",
      ...readdirSync(resolve(ROOT, "src/components/apps"))
        .filter((f) => f.endsWith(".tsx") && !f.endsWith(".test.tsx"))
        .map((f) => `src/components/apps/${f}`),
    ];
    const offenders: string[] = [];
    for (const rel of files) {
      const code = readFileSync(resolve(ROOT, rel), "utf8")
        .replace(/\/\*[\s\S]*?\*\//g, "")
        .replace(/\/\/[^\n]*/g, "");
      for (const tag of buttonTags(code)) {
        if (/border (border-border-divider|danger-border)/.test(tag) && !/btn-/.test(tag)) {
          offenders.push(`${rel}: ${tag.replace(/\s+/g, " ").slice(0, 90)}`);
        }
      }
    }
    expect(offenders, "outlined ghost button(s): use btn-solid / btn-accent").toEqual([]);
  });

  it("ProfileTab's account actions use the neutral tone, not a ghost one", () => {
    // The original bug, pinned at its source: the two buttons next to the
    // avatar were the app's only `btn-outline` users — bordered ghosts in a
    // row of solid fills. Also a named check so the regression reads as
    // "this specific pair is neutral" rather than only the blanket rule
    // above, which a future rename could make vacuous.
    const code = readFileSync(resolve(ROOT, "src/components/settings/ProfileTab.tsx"), "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/\/\/[^\n]*/g, "");
    const tones = [...code.matchAll(/(?<![\w-])(btn-[a-z0-9-]+)/g)].map((m) => m[1]);
    expect(tones.length, "expected the two account-action buttons").toBeGreaterThan(0);
    expect(new Set(tones)).toEqual(new Set(["btn-solid"]));
  });

  it("btn-solid hover is the accent wash, not an accent ring", () => {
    // The CSS-class buttons (Settings / AgentSetup "Reset", …) are NOT
    // Tailwind `hover:bg-*` call sites, so they need their own rule — but it
    // must speak the same hover language as everything else: the accent
    // WASH on the background (`interactiveHover` / `.context-menu-item:hover`
    // in globals.css). An inset accent ring made these the only controls in
    // the app whose hover cue was a border.
    //
    // `.btn-solid` ink is dark in both modes, so the wash stays readable.
    // The white-text fills keep the opaque-fill + ring recipe — they are the
    // `bg-btn-solid` call sites, not this class.
    for (const selector of [".btn-solid:hover {", ".dark .btn-solid:hover {"]) {
      const start = css.indexOf(selector);
      expect(start, `missing ${selector}`).toBeGreaterThan(-1);
      const rule = css.slice(start, css.indexOf("}", start));
      expect(rule, `${selector} lost its accent cue`).toContain("--color-accent");
      expect(rule, `${selector} must be a translucent accent wash`).toMatch(
        /background:\s*color-mix\(in oklab, var\(--color-accent\)/,
      );
      expect(rule, `${selector} paints a ring/border`).not.toContain("box-shadow");
      expect(rule, `${selector} kept an opaque fill`).not.toMatch(/background:\s*#[0-9a-f]{6}/i);
    }
  });
});