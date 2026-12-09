/**
 * The light-mode outer hairline has one weight in every pack.
 *
 * `--color-border-outer` draws the edge of every raised container: dialog,
 * menu, popover, dropdown, folded card. Measured against the surface it sits
 * on, the neutral pack's edge is a ratio of ~1.19 (Y_plane / Y_edge). The six
 * tinted packs were shipped at 73–76% lightness — a ratio of ~1.8, i.e. half
 * again as heavy as the neutral one — so a menu that read as "an outlined box"
 * in default read as a drawn rectangle in every tinted pack. Retuned to sit in
 * the neutral band; this test is what stops the next retint from drifting back
 * (a ratio is not visible in a hex code, so nothing else would catch it).
 *
 * The relation the retune relies on — an internal seam stays stronger than the
 * container edge — is asserted too, in the same direction the dark scopes
 * already use (outer 13% / divider 17%).
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { THEME_PACKS } from "./themePacks";

const __dirname = dirname(fileURLToPath(import.meta.url));
const THEMES_DIR = resolve(__dirname, "themes");

/** `--theme-chroma` (the packs' shared saturation knob), from the contract. */
const CHROMA = Number(
  /--theme-chroma:\s*(\d+(?:\.\d+)?)%/.exec(
    readFileSync(resolve(__dirname, "globals.css"), "utf8"),
  )![1],
);

function scopeValue(css: string, selector: string, token: string): string | undefined {
  const start = css.indexOf(selector);
  if (start < 0) return undefined;
  return css.slice(start, css.indexOf("}", start))
    .match(new RegExp(`^\\s*${token}:\\s*([^;]+);`, "m"))?.[1];
}

/** `hsl(H S L)` → [h, s, l]. Saturation is whatever the packs write: a bare
 *  `var(--theme-chroma)`, that token times a factor, or a literal percentage. */
function hsl(value: string): [number, number, number] {
  const m = /hsl\(([\d.]+)\s+(?:(calc\()?var\(--theme-chroma\)(?:\s*\*\s*([\d.]+))?\)?|([\d.]+)%)\s+([\d.]+)%/.exec(
    value,
  );
  if (!m) throw new Error(`not a plain hsl(): ${value}`);
  const sat =
    m[4] !== undefined ? Number(m[4]) : CHROMA * (m[3] !== undefined ? Number(m[3]) : 1);
  return [Number(m[1]), sat, Number(m[5])];
}

/** Relative luminance (WCAG) of an HSL triple. */
function luminance([h, s, l]: [number, number, number]): number {
  const sat = s / 100;
  const lig = l / 100;
  const a = sat * Math.min(lig, 1 - lig);
  const f = (n: number) => {
    const k = (n + h / 30) % 12;
    return lig - a * Math.max(-1, Math.min(k - 3, 9 - k, 1));
  };
  const lin = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  const [r, g, b] = [f(0), f(8), f(4)].map(lin);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** Plane/edge luminance ratio of one pack's light scope. */
function edgeWeight(id: string): number {
  const css = readFileSync(resolve(THEMES_DIR, `${id}.css`), "utf8");
  const scope = `:root.theme-${id} {`;
  const edge = scopeValue(css, scope, "--color-border-outer");
  const plane = scopeValue(css, scope, "--color-modal-surface");
  const divider = scopeValue(css, scope, "--color-border-divider");
  expect(edge, `${id} light --color-border-outer`).toBeDefined();
  expect(plane, `${id} light --color-modal-surface`).toBeDefined();
  expect(divider, `${id} light --color-border-divider`).toBeDefined();

  const edgeY = luminance(hsl(edge!));
  const planeY = luminance(hsl(plane!));
  // A seam inside the container must still read stronger than its edge.
  expect(luminance(hsl(divider!)), `${id} divider vs edge`).toBeLessThan(edgeY);
  return planeY / edgeY;
}

describe("light-mode outer hairline weight", () => {
  it("sits in the neutral pack's band in every pack", () => {
    const neutral = edgeWeight("default");
    expect(neutral).toBeGreaterThan(1.15);
    expect(neutral).toBeLessThan(1.25);
    for (const pack of THEME_PACKS) {
      const weight = edgeWeight(pack.id);
      expect(weight, `${pack.id} edge weight vs default`).toBeGreaterThan(neutral - 0.06);
      expect(weight, `${pack.id} edge weight vs default`).toBeLessThan(neutral + 0.06);
    }
  });
});