// @vitest-environment jsdom
/**
 * A provider with two API keys drills into an account fly-out
 * (`provider → model → account`). The fly-out is portalled OUTSIDE the main
 * panel's box, so the menu's outside-click handler must know about it too —
 * otherwise the mousedown that starts the account click is read as "clicked
 * away", and the pick never reaches `onSelect`. That is the bug this pins:
 * the fly-out rendered, hovered fine, and swallowed every click.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { ModelMenu } from "./ChatPanel";

const MODELS = [{ name: "deepseek-flash", provider: "deepseek" }];
const ACCOUNTS = {
  deepseek: [
    { accountId: "acc-1", alias: "yuyue-agent", preview: "sk-…1" },
    { accountId: "acc-2", alias: "yuchuanxin-agent", preview: "sk-…2" },
  ],
};

function renderMenu(onSelect = vi.fn()) {
  render(
    <ModelMenu
      models={MODELS}
      accountsByProvider={ACCOUNTS}
      currentModel="deepseek-flash"
      currentProvider="deepseek"
      currentAccountId="acc-1"
      onSelect={onSelect}
    />,
  );
  return onSelect;
}

/** Open the menu, then hover the multi-key model row to open the fly-out. */
function openAccounts() {
  // Closed menu, so the only button on screen is the trigger.
  fireEvent.click(screen.getAllByRole("button")[0]);
  // The row is the one with the model id as its title (the trigger has none).
  fireEvent.mouseEnter(screen.getByTitle("deepseek-flash"));
  return screen.getByText("yuchuanxin-agent").closest("button") as HTMLButtonElement;
}

beforeEach(() => {
  cleanup();
  localStorage.clear();
});

describe("ModelMenu account fly-out", () => {
  it("reports the clicked account to onSelect", () => {
    const onSelect = renderMenu();
    const accountBtn = openAccounts();

    // A real click is mousedown → mouseup → click; the outside-click guard
    // listens on mousedown, so it has to be part of the simulation.
    fireEvent.mouseDown(accountBtn);
    fireEvent.click(accountBtn);

    expect(onSelect).toHaveBeenCalledWith("deepseek-flash", "deepseek", "acc-2");
  });

  it("remembers the last-used account for the provider", () => {
    renderMenu();
    const accountBtn = openAccounts();
    fireEvent.mouseDown(accountBtn);
    fireEvent.click(accountBtn);

    expect(localStorage.getItem("acowork:last-account:deepseek")).toBe("acc-2");
  });
});
