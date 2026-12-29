// @vitest-environment jsdom
/**
 * Card chrome — regression tests for the "no highlight color on card borders /
 * titles" rule.
 *
 * Why this file exists:
 *   User-visible defect: the chat interaction cards had been restyled so the
 *   card OUTLINE and the HEADER TITLE were painted with the brand highlight
 *   (`--color-accent`). The global design language allows the highlight color
 *   on exactly one thing — a BUTTON BACKGROUND (`btn-accent` /
 *   `bg-accent-strong`, globals.css:1649-1670). A card wears the neutral
 *   hairline and its title wears the regular text tier.
 *
 *   Second regression, same family: the chat block had been given the accent
 *   wash on its ANSWER panel, which `ExploreBlock` does too (its tool-result
 *   panel) — so the guard is stated as "no accent border, no accent title",
 *   not as "no accent anywhere in the file".
 *
 * What this pins:
 *   1. The execution-session card shell (`AskQuestionCard`) is
 *      `border-chat-border` and carries no `--color-accent` anywhere in its
 *      border or header class. Its header uses the shared neutral card-header
 *      recipe (`bg-chat-title` + `text-text`) — the same one CodeBlock uses.
 *   2. The accent BUTTONS inside the cards survive the fix — a card that loses
 *      its accent border must not also lose its primary action.
 *
 * The chat-side card (`InlineInteractionCard`) is gone: ADR-106 D8 moves the
 * round's pending decision into the docked round card (`RoundCardActions.tsx`),
 * which composes the shared card parts this file pins.
 *
 * Why rendered DOM for the card and source scanning for the button guard:
 *   The shell/header class strings are what the browser paints, so reading them
 *   off the rendered element is the honest assertion. The button guard spans two
 *   files whose full render needs the whole chat store harness; the class
 *   literal there is the spec (same trade-off as capsule.test.tsx).
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { render } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AskQuestionCard } from "./AskQuestionCard";
import { ChatPopupDock } from "./ChatPopupDock";
import { SubagentApprovalCard } from "./SubagentApprovalCard";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

// AskQuestionCard reads the runtime heartbeat for its countdown; an empty
// agent-state map means "no progress yet", which is the state we style-test.
vi.mock("../../stores/chatStore", () => ({
  useChatStore: Object.assign(
    (selector: (state: unknown) => unknown) => selector({ agentStates: {} }),
    { getState: () => ({}) },
  ),
}));

const __dirname = dirname(fileURLToPath(import.meta.url));

/** The card shell is the `overflow-hidden rounded-md border …` wrapper; the
 *  header bar is its first child. */
function shellOf(container: HTMLElement): HTMLElement {
  const shell = container.querySelector("div[class*='overflow-hidden'][class*='border']");
  if (!shell) throw new Error("card shell not found");
  return shell as HTMLElement;
}

function headerOf(shell: HTMLElement): HTMLElement {
  const header = shell.firstElementChild as HTMLElement;
  expect(header?.className).toContain("border-b");
  return header;
}

describe("interaction card chrome", () => {
  it("AskQuestionCard (execute-session surface): neutral border and header", () => {
    const { container } = render(
      <AskQuestionCard
        event={{
          request_id: "q1",
          question: "Pick one",
          options: [{ label: "A" }, { label: "B" }],
        } as never}
        agentId="ag"
        sessionId="s1"
        onAnswer={vi.fn()}
      />,
    );
    const shell = shellOf(container);
    expect(shell.className).toContain("border-chat-border");
    expect(shell.className).not.toContain("--color-accent");
    const header = headerOf(shell);
    expect(header.className).toContain("bg-chat-title");
    expect(header.className).toContain("text-text");
    expect(header.className).not.toContain("--color-accent");
  });

  it("the fix does not strip the accent BUTTONS inside the cards", () => {
    // The rule is "the highlight paints a BUTTON BACKGROUND", and the accent
    // primary action now lives in the shared card parts: the ask-question
    // body recipe (`QuestionAnswerForm`, `btn-accent`) and the block card's
    // approval pair (an inline `--color-accent-strong` background). Either is
    // acceptable; a card that lost its primary action to the neutral-border
    // fix would not be.
    const recipes: Record<string, string> = {
      "QuestionAnswerForm.tsx": "btn-accent",
      "RoundCardActions.tsx": "--color-accent-strong",
    };
    for (const [file, marker] of Object.entries(recipes)) {
      const src = readFileSync(resolve(__dirname, file), "utf8");
      expect(src, `${file} must keep its accent primary action`).toContain(marker);
    }
  });

  /** Regression (2026-11-07): the chat block had re-invented the card.
   *
   * `BlockCardActions` painted its own costume — a bare title row, full-width
   * option buttons, an unstyled `<input>` next to a small button — and
   * `ChatNoticeEventRow` hand-copied the shell recipe with drifted paddings.
   * The rule the comments had claimed for a year ("one question, one
   * costume") is now structural: both chat-side cards compose the shared
   * parts, and the old invented chrome must not come back.
   */
  it("the chat-side cards compose the shared shell, not a copy of it", () => {
    for (const file of ["RoundCardActions.tsx", "ChatNoticeEventRow.tsx"]) {
      const src = readFileSync(resolve(__dirname, file), "utf8");
      expect(src, `${file} must wear the shared card shell`).toContain(
        'import { InteractionCardShell } from "./InteractionCardShell"',
      );
      // The header recipe belongs to the shell alone: a second copy of
      // `bg-chat-title` in a card file is a drift waiting to happen.
      expect(src, `${file} must not re-copy the card header recipe`).not.toContain(
        "bg-chat-title",
      );
    }
    // The invented chrome of the old block card is gone for good: the bare
    // free-text input that read as "not an input field".
    const block = readFileSync(resolve(__dirname, "RoundCardActions.tsx"), "utf8");
    expect(block).not.toContain("bg-transparent px-1.5 py-0.5");
  });

  /** Regression (2026-11-13): the projected subagent approval card had been
   *  drawn INSIDE the transcript as a flat strip — a warning-coloured border
   *  and a tinted fill, a costume no popup menu wears. The chat's floating
   *  cards now share ONE dock (`ChatPopupDock`): popup-menu material, centred
   *  above the bottom stack (todo strip included), one width cap, one height
   *  cap with in-panel scroll. The flat strip must not come back.
   */
  it("the popup dock wears the menu material, not a state-coloured strip", () => {
    const dock = readFileSync(resolve(__dirname, "ChatPopupDock.tsx"), "utf8");
    // Panel: neutral hairline + modal surface + elevation + radius, and the
    // unified size caps (width and scrollable height).
    expect(dock).toContain("border-border-outer");
    expect(dock).toContain("bg-modal-surface");
    expect(dock).toContain("shadow-xl");
    expect(dock).toContain("rounded-lg");
    expect(dock).toContain("max-w-2xl");
    expect(dock).toContain("max-h-[45vh]");
    expect(dock).toContain("overflow-y-auto");
    // Position: centred above its host.
    expect(dock).toContain("bottom-full");
    expect(dock).toContain("justify-center");
    // No state colour anywhere in the dock recipe.
    expect(dock).not.toContain("border-warning");
    expect(dock).not.toContain("bg-warning");
  });

  it("the subagent approval card composes the shared shell and wraps long content", () => {
    const card = readFileSync(resolve(__dirname, "SubagentApprovalCard.tsx"), "utf8");
    expect(card).toContain('import { InteractionCardShell } from "./InteractionCardShell"');
    // The old flat costume is gone for good.
    expect(card).not.toContain("border-warning");
    expect(card).not.toContain("bg-warning");
    // Long command previews wrap instead of overflowing the dock.
    expect(card).toContain("break-words");
    expect(card).toContain("min-w-0");
  });

  it("ChatPanel docks projected cards instead of drawing them in the transcript", () => {
    const panel = readFileSync(resolve(__dirname, "ChatPanel.tsx"), "utf8");
    // The flat warning strip (both the inline block and the overlay strip) is
    // gone; the projected cards go through the shared dock + card.
    expect(panel).not.toContain("bg-warning-surface/40");
    expect(panel).toContain('import { ChatPopupDock } from "./ChatPopupDock"');
    expect(panel).toContain('import { SubagentApprovalCard } from "./SubagentApprovalCard"');
  });

  it("a rendered approval card in the dock: modal-surface panel, neutral card", () => {
    const { container } = render(
      <ChatPopupDock>
        <SubagentApprovalCard
          approval={{
            type: "tool_approval_needed",
            request_id: "a1",
            tool_name: "bash",
            risk_level: "Medium",
            params: {},
            params_summary: "",
            shell_command: {
              command: "echo a-very-long-command-that-must-wrap-instead-of-overflowing-the-dock-panel",
              preview: "echo a-very-long-command-that-must-wrap-instead-of-overflowing-the-dock-panel",
              risk_assessment: "",
            },
          }}
          onDecide={vi.fn()}
        />
      </ChatPopupDock>,
    );
    const panel = container.querySelector("[data-testid='chat-popup-dock'] > div");
    expect(panel?.className).toContain("border-border-outer");
    expect(panel?.className).toContain("bg-modal-surface");
    expect(panel?.className).toContain("shadow-xl");
    const shell = container.querySelector("div[class*='border-chat-border']");
    expect(shell).not.toBeNull();
    expect(shell?.className).not.toContain("warning");
  });
});
