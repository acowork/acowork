// @vitest-environment jsdom
/**
 * A model pill with no model name yet must be the bare logo circle.
 *
 * Right after the model is picked elsewhere, the session's `model` is still
 * the empty string. `?? t("modelFallback")` let `""` through, so the pill
 * rendered an empty label and kept its chevron — a chevron is the affordance
 * for "a name is drawn out here", and there was none. The drawer now collapses
 * on an absent label: hover and open menu included, so the row reads as
 * logo · usage · send, exactly like the idle state.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { ModelMenu } from "./ChatPanel";

const MODELS = [{ name: "gpt-5", provider: "openai" }];

const renderPill = (currentModel: string | null) =>
  render(
    <ModelMenu
      models={MODELS}
      accountsByProvider={{}}
      currentModel={currentModel}
      currentProvider="openai"
      currentAccountId={null}
      onSelect={() => {}}
      drawerLabel
    />,
  );

// The drawer's hover handler sits on the outermost wrapper, two boxes above
// the trigger (React's onMouseEnter does not bubble, so firing it on the
// button would never reach it).
const hoverDrawer = (trigger: HTMLElement) =>
  fireEvent.mouseEnter(
    (trigger.closest("[data-toolbar-btn]")?.parentElement ?? trigger) as HTMLElement,
  );

// The collapse is inline `display: none` on the label + chevron (a child that
// costs no width), so reading that style IS reading the collapsed state.
const parts = (trigger: HTMLElement) => ({
  label: (trigger.querySelector("[data-toolbar-text]") as HTMLElement).style.display,
  chevron: (trigger.querySelector("[data-toolbar-chevron]") as HTMLElement).style.display,
});

beforeEach(() => cleanup());

describe("ModelMenu with no model name", () => {
  const trigger = () =>
    screen.getByRole("button", { name: "chatPanel.selectModel" });

  it("hides the label and the chevron while hovered", () => {
    renderPill("");
    hoverDrawer(trigger());
    expect(parts(trigger())).toEqual({ label: "none", chevron: "none" });
  });

  it("keeps them hidden while the menu is open", () => {
    renderPill("");
    fireEvent.click(trigger());
    expect(parts(trigger())).toEqual({ label: "none", chevron: "none" });
  });

  it("still names the control after the collapsed label", () => {
    renderPill("");
    expect(trigger()).toBeTruthy();
  });

  it("draws the name and the chevron out when there is a model", () => {
    renderPill("openai/gpt-5");
    const open = screen.getByRole("button", { name: /gpt-5/ });
    hoverDrawer(open);
    expect(parts(open)).toEqual({ label: "", chevron: "" });
  });
});