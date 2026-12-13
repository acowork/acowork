// @vitest-environment jsdom
/**
 * The reasoning depth moved INTO the model menu (it used to be its own chip on
 * the strip below the composer). Two things are load-bearing and easy to lose
 * in a refactor:
 *
 *   1. the level is visible on the menu's footer row (above "Add Model")
 *      without opening anything (the current depth stays readable), and
 *   2. the second level offers `auto` / `off` PLUS the levels the model
 *      declares, and a pick is what reaches the caller — a level the model
 *      does not declare must never be offered. It is a panel SWAP, not a
 *      floating fly-out, so a neighbouring pane can never cover it.
 */
// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { ModelMenu } from "./ChatPanel";

const MODELS = [{ name: "gpt-5", provider: "openai", reasoning: true }];

function renderMenu(onEffortChange = vi.fn()) {
  render(
    <ModelMenu
      models={MODELS}
      accountsByProvider={{}}
      currentModel="gpt-5"
      currentProvider="openai"
      currentAccountId={null}
      onSelect={() => {}}
      effort="high"
      effortLevels={["low", "high"]}
      onEffortChange={onEffortChange}
    />,
  );
  return onEffortChange;
}

beforeEach(() => cleanup());

describe("ModelMenu reasoning depth", () => {
  it("shows the current level on the menu's footer row", () => {
    renderMenu();
    fireEvent.click(screen.getByRole("button", { name: /gpt-5/ }));

    // The row label is the menu title key; its value is the current level.
    const row = screen.getByText("chatPanel.reasoningMenuTitle").closest("button");
    expect(row?.textContent).toContain("chatPanel.reasoningHigh");
  });

  it("offers auto / off plus the model's own levels, and reports the pick", () => {
    const onEffortChange = renderMenu();
    fireEvent.click(screen.getByRole("button", { name: /gpt-5/ }));
    fireEvent.click(screen.getByText("chatPanel.reasoningMenuTitle"));

    const levels = screen.getByTestId("effort-levels");
    const labels = Array.from(levels.querySelectorAll("button")).map((b) => b.textContent);
    expect(labels).toEqual([
      "chatPanel.reasoningAuto",
      "chatPanel.reasoningOff",
      "chatPanel.reasoningLow",
      "chatPanel.reasoningHigh",
    ]);

    fireEvent.click(screen.getByText("chatPanel.reasoningLow"));
    expect(onEffortChange).toHaveBeenCalledWith("low");
    // The pick also closes the menu, as a model pick does.
    expect(screen.queryByTestId("effort-levels")).toBeNull();
  });

  it("renders no depth row for a model that does not reason", () => {
    render(
      <ModelMenu
        models={MODELS}
        accountsByProvider={{}}
        currentModel="gpt-5"
        currentProvider="openai"
        currentAccountId={null}
        onSelect={() => {}}
        effort={null}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /gpt-5/ }));
    expect(screen.queryByText("chatPanel.reasoningMenuTitle")).toBeNull();
  });
});
describe("ModelMenu drawer trigger", () => {
  const renderDrawer = () =>
    render(
      <ModelMenu
        models={MODELS}
        accountsByProvider={{}}
        currentModel="gpt-5"
        currentProvider="openai"
        currentAccountId={null}
        onSelect={() => {}}
        drawerLabel
      />,
    );

  it("shows only the logo until the pointer is inside, then the model name", () => {
    renderDrawer();
    const btn = screen.getByRole("button", { name: /gpt-5/ });
    const label = screen.getByText("gpt-5");
    expect(label.style.display).toBe("none");
    // Idle = the circle: no drawn-out chrome in the class list either.
    expect(btn.className.split(" ")).toContain("w-8");
    expect(btn.className.split(" ")).not.toContain("bg-surface-hover");
    fireEvent.mouseOver(btn);
    expect(label.style.display).toBe("");
    expect(btn.className.split(" ")).toContain("bg-surface-hover");
    fireEvent.mouseOut(btn, { relatedTarget: document.body });
    expect(label.style.display).toBe("none");
    expect(btn.className.split(" ")).not.toContain("bg-surface-hover");
  });

  it("keeps the drawer open while its own menu is open", () => {
    renderDrawer();
    const btn = screen.getByRole("button", { name: /gpt-5/ });
    fireEvent.click(btn);
    // The menu now lists the same id, so the pill's label is the first one.
    expect(screen.getAllByText("gpt-5")[0].style.display).toBe("");
  });

  it("keeps the drawn-out chrome after the pointer moves into the menu", () => {
    // The bug this pins: the expanded look was CSS `:hover`, so the moment
    // the pointer crossed into the open menu the pill lost its padding and
    // its drawn-out width while the name stayed visible — a shrunken capsule
    // under an open menu. The state is a class now, owned by the drawer.
    //
    // Geometry only: an OPEN dropdown wears the global accent instead of the
    // neutral hover wash (`DROPDOWN_TRIGGER_ACTIVE_CLASS`), so the colour
    // classes are legitimately swapped out here.
    renderDrawer();
    const btn = screen.getByRole("button", { name: /gpt-5/ });
    fireEvent.mouseOver(btn);
    fireEvent.click(btn);
    fireEvent.mouseOut(btn, { relatedTarget: document.body });

    const cls = btn.className;
    for (const drawnOut of ["w-auto", "px-1.5", "justify-start"]) {
      expect(cls.split(" ")).toContain(drawnOut);
    }
    expect(cls.split(" ")).not.toContain("w-8");
    expect(screen.getAllByText("gpt-5")[0].style.display).toBe("");
  });
});
