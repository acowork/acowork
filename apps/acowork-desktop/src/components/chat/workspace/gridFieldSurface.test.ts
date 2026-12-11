/**
 * The bot-card grid needs a FIELD its cards stand out from.
 *
 * The bug this pins: a card has two greys — `right-panel` for its title and
 * composer bands, `chat-body` for its message body — and the grid painted its
 * field with `chat-body` as well. Card body and background were literally the
 * same token (measured on screen: both #FCFCFC, contrast 1.00), so the only
 * thing left separating a card from the field was its bands, which sit 2
 * lightness points off `chat-body` in the coloured packs. The user's report:
 * "default is barely passable, the coloured themes fuse the field with the
 * card's title/bottom".
 *
 * The field therefore takes the step ABOVE both card greys — `panel-inset`,
 * the brightest plane of the surface ladder — instead of one of them. This
 * file pins the choice and the resulting separation in every theme pack and
 * both scopes, so a future pack (or a future field) cannot quietly land the
 * field back between the two card greys.
 *
 * Why source scanning + theme math: jsdom neither lays out nor composites
 * these planes, and the grid pulls in Tauri / MQTT stores. Same approach as
 * `styles/chatBubbleContrast.test.ts` and `components/common/capsule.test.tsx`.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { THEME_PACKS } from "../../../styles/themePacks";

const __dirname = dirname(fileURLToPath(import.meta.url));
const SRC = resolve(__dirname, "../../..");
const THEMES_DIR = resolve(SRC, "styles/themes");

const read = (rel: string) => readFileSync(resolve(SRC, rel), "utf8");

function scopeBody(css: string, selector: string): string {
  const start = css.indexOf(selector);
  expect(start, `missing ${selector}`).toBeGreaterThanOrEqual(0);
  return css.slice(start, css.indexOf("}", start));
}

/** The packs write `hsl(<hue> var(--theme-chroma) <L>%)`; lightness is trailing. */
function lightness(scope: string, name: string): number {
  const m = new RegExp(`^\\s*${name}:\\s*hsl\\([^;]*?(\\d+(?:\\.\\d+)?)%\\s*\\);`, "m").exec(scope);
  expect(m, `token ${name} not found`).not.toBeNull();
  return Number(m![1]);
}

/** WCAG relative luminance of an hsl colour, given its lightness. */
function luminance(lightnessPct: number, h = 0, s = 0): number {
  const l = lightnessPct / 100;
  const k = (n: number) => (n + h / 30) % 12;
  const a = (s / 100) * Math.min(l, 1 - l);
  const f = (n: number) => l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)));
  const channel = (v: number) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  return 0.2126 * channel(f(0)) + 0.7152 * channel(f(8)) + 0.0722 * channel(f(4));
}

const ratio = (a: number, b: number) => {
  const [hi, lo] = a > b ? [a, b] : [b, a];
  return (hi + 0.05) / (lo + 0.05);
};

describe("the chat grid's field", () => {
  it("is the plane above the card greys, not one of them", () => {
    const pane = read("components/layout/MiddleChatPane.tsx");
    expect(pane).toMatch(/GRID_SHELL_CN = cn\(CAPSULE_PANE_CN, "min-w-\[338px\] flex-1 bg-panel-inset"\)/);
    expect(pane).toMatch(/<div className=\{GRID_SHELL_CN\}>\s*<ChatWorkspaceGrid/);
    // The fullscreen surfaces keep the chat plane — this is the grid's field,
    // not a global repaint of the chat. They own their shells (`AgentPage` /
    // `GroupChatPanel`); `MiddleChatPane` renders them, it does not style them.
    const agentPage = read("components/chat/AgentPage.tsx");
    expect(agentPage).toMatch(/SHELL_CN = cn\(CAPSULE_PANE_CN, "min-w-\[338px\] flex-1 bg-chat-body"\)/);
    expect(read("components/chat/GroupChatPanel.tsx")).toContain("flex-1 bg-chat-body");
  });

  it("separates the field from the card's bands in every pack and scope", () => {
    for (const pack of THEME_PACKS) {
      const css = readFileSync(resolve(THEMES_DIR, `${pack.id}.css`), "utf8");
      for (const scope of [`theme-${pack.id}`, `theme-${pack.id}.dark`]) {
        const body = scopeBody(css, `:root.${scope} {`);
        const field = lightness(body, "--color-panel-inset");
        const bands = lightness(body, "--color-right-panel");
        const dark = scope.endsWith(".dark");

        // Light: the field is the brightest plane, above the card's bands.
        // Dark: it recedes below them (raised reads lighter in that scope).
        if (dark) expect(field, `${scope} field under bands`).toBeLessThan(bands);
        else expect(field, `${scope} field over bands`).toBeGreaterThan(bands);

        expect(
          ratio(luminance(field), luminance(bands)),
          `${scope}: field ${field}% vs bands ${bands}%`,
        ).toBeGreaterThan(1.08);
      }
    }
  });

  it("leaves the card's own greys alone — its body stays the chat plane", () => {
    const card = read("components/chat/workspace/MiniChatCard.tsx");
    // Peer bubbles are drawn for `bg-chat-body`; re-pointing the body would
    // trade one low-contrast pair for another.
    expect(card).toContain("overflow-hidden bg-chat-body px-2");
    expect(card).toContain("bg-right-panel text-text");
  });

  it("wears the SAME dotted field as the workflow canvas", () => {
    const grid = read("components/chat/workspace/ChatWorkspaceGrid.tsx");
    const canvas = read("views/pm/workflow/WorkflowCanvas.tsx");
    const dot = (src: string) =>
      /radial-gradient\(circle at 1px 1px, color-mix\(in srgb, var\(--color-text\) 7%/.test(src);
    // One dot grid for the app's two big backgrounds: the workflow canvas and
    // the bot-card field. Two different dot grids read as two different apps.
    expect(dot(grid)).toBe(true);
    expect(dot(canvas)).toBe(true);
  });
});
