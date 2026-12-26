// @vitest-environment jsdom
/**
 * The reasoning depth lives in the model menu as a slider right under the
 * title — ONE level, no drill-down. Two things are load-bearing and easy to
 * lose in a refactor:
 *
 *   1. the current level is readable without touching anything (the label next
 *      to the slider, and the range input's `aria-valuetext`), and
 *   2. the slider offers `auto` / `off` PLUS the levels the model declares, and
 *      the pick reaches the caller on RELEASE — a drag across the track must
 *      not write a config per level it passes, and a level the model does not
 *      declare must never be offered.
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
  it("shows the current level beside the slider, on the menu's first level", () => {
    renderMenu();
    fireEvent.click(screen.getByRole("button", { name: /gpt-5/ }));

    // One level only: no back header, no second view to drill into.
    expect(screen.queryByLabelText("chatPanel.modelMenuBack")).toBeNull();
    expect(screen.getByText("chatPanel.reasoningMenuTitle")).toBeTruthy();
    expect(screen.getByText("chatPanel.reasoningHigh")).toBeTruthy();
  });

  it("offers auto / off plus the model's own levels, and commits on release", () => {
    const onEffortChange = renderMenu();
    fireEvent.click(screen.getByRole("button", { name: /gpt-5/ }));

    const slider = screen.getByRole("slider") as HTMLInputElement;
    // auto, off + the two levels the model declares; `high` is the current pick.
    expect(slider.max).toBe("3");
    expect(slider.value).toBe("3");
    expect(slider.getAttribute("aria-valuetext")).toBe("chatPanel.reasoningHigh");

    // Dragging paints the thumb but does not write a config per step...
    fireEvent.change(slider, { target: { value: "2" } });
    expect(onEffortChange).not.toHaveBeenCalled();
    expect(screen.getByText("chatPanel.reasoningLow")).toBeTruthy();

    // ...the release is what reaches the caller, and the menu stays open.
    fireEvent.pointerUp(slider);
    expect(onEffortChange).toHaveBeenCalledWith("low");
    expect(screen.getByRole("slider")).toBeTruthy();
  });

  it("releasing on the level already in force writes nothing", () => {
    const onEffortChange = renderMenu();
    fireEvent.click(screen.getByRole("button", { name: /gpt-5/ }));

    const slider = screen.getByRole("slider") as HTMLInputElement;
    fireEvent.change(slider, { target: { value: "3" } });
    fireEvent.pointerUp(slider);
    expect(onEffortChange).not.toHaveBeenCalled();
  });

  it("renders no slider for a model that does not reason", () => {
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
    expect(screen.queryByRole("slider")).toBeNull();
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
