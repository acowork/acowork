/**
 * The bot-card grid needs a FIELD its cards stand out from.
 *
 * Flow capsules wear `cardSurface` (`bg-card-face` + `.card-lift`) — same
 * raised face as workflow nodes. The field therefore takes `page-bg`, the
 * plane the workflow / dashboard already sit on. The earlier pick was
 * `panel-inset` (brightest rung) because the grid used to paint mini chat
 * cards whose bands were `right-panel`; that inverted the ladder once the
 * capsules switched to `card-face` (a darker face on a brighter plane).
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

describe("the chat grid's field", () => {
  it("is the same page plane the workflow canvas sits on", () => {
    const pane = read("components/layout/MiddleChatPane.tsx");
    expect(pane).toMatch(/GRID_SHELL_CN = cn\(CAPSULE_PANE_CN, "min-w-\[338px\] flex-1 bg-page-bg"\)/);
    expect(pane).toMatch(/<div className=\{GRID_SHELL_CN\}>\s*<ChatWorkspaceGrid/);
    // The fullscreen surfaces keep the chat plane — this is the grid's field,
    // not a global repaint of the chat. They own their shells (`AgentPage` /
    // `GroupChatPanel`); `MiddleChatPane` renders them, it does not style them.
    const agentPage = read("components/chat/AgentPage.tsx");
    expect(agentPage).toMatch(/SHELL_CN = cn\(CAPSULE_PANE_CN, "min-w-\[338px\] flex-1 bg-chat-body"\)/);
    expect(read("components/chat/GroupChatPanel.tsx")).toContain("flex-1 bg-chat-body");
  });

  it("keeps the card face above the page plane in every pack and scope", () => {
    // Same floor `styles/cardLift.test.ts` pins for workflow nodes: the page
    // sits ≥2 lightness points under the face so the lift reads as a face,
    // not a hole.
    for (const pack of THEME_PACKS) {
      const css = readFileSync(resolve(THEMES_DIR, `${pack.id}.css`), "utf8");
      for (const scope of [`theme-${pack.id}`, `theme-${pack.id}.dark`]) {
        const body = scopeBody(css, `:root.${scope} {`);
        const field = lightness(body, "--color-page-bg");
        const face = lightness(body, "--color-card-face");
        expect(
          field,
          `${scope}: page plane (${field}%) must sit under the card face (${face}%)`,
        ).toBeLessThanOrEqual(face - 2);
      }
    }
  });

  it("raises every flow capsule — roots and leaves — on the shared card face", () => {
    const card = read("components/chat/workspace/ChatFlowCard.tsx");
    expect(card).toContain('from "../../../lib/ui-styles"');
    expect(card).toContain("cardSurface");
    expect(card).toContain("rounded-full");
    expect(card).not.toContain("bg-chat-body");
    // Leaf chat/exec used to opt out into a bordered `panel-block` wash —
    // shadow mode then only lifted bot / group / member. One surface now.
    expect(card).not.toContain("bg-panel-block");
    expect(card).not.toMatch(/isLeaf \? "border/);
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
