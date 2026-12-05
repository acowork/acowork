import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("./SettingsPage", () => ({
  SettingsPage: ({
    dialog,
    onClose,
  }: {
    dialog?: boolean;
    onClose?: () => void;
  }) => (
    <div data-testid="settings-page-stub">
      {dialog ? "dialog" : "page"}
      <button type="button" onClick={onClose}>
        close-stub
      </button>
    </div>
  ),
}));

import { SettingsDialog } from "./SettingsDialog";

describe("SettingsDialog", () => {
  it("renders the two-column dialog shell without a top Settings header", () => {
    const onClose = vi.fn();
    render(<SettingsDialog open initialTab="appearance" onClose={onClose} />);
    expect(screen.getByRole("dialog", { name: "navBar.settings" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "navBar.settings" })).toBeNull();
    expect(screen.getByTestId("settings-page-stub").textContent).toContain("dialog");
    fireEvent.click(screen.getByText("close-stub"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("stays unmounted when closed", () => {
    const { container } = render(
      <SettingsDialog open={false} onClose={() => {}} />,
    );
    expect(container.firstChild).toBeNull();
  });
});
