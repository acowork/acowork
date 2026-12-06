/**
 * The right-panel toggle moved out of the title bar into the chat tab strip
 * (right of the 🕐 history button). These are the assertions that used to
 * live in `TitleBar.test.tsx`: the glyph carries its state in the pane's
 * fill, and the button reads/writes `layoutStore.rightPanelCollapsed` rather
 * than a local snapshot — the panel can also be collapsed from RightNavBar
 * or the panel itself.
 */
import { describe, expect, it, vi } from "vitest";
import { act, render, screen, fireEvent } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { RightPanelIcon, RightPanelToggle } from "./RightPanelToggle";
import { useLayoutStore } from "../../stores/layoutStore";

// The label is a t() key here (i18n is mocked to identity).
const panelBtn = () => screen.getByRole("button", { name: /RightPanel/i });

describe("RightPanelToggle", () => {
  it("glyph shows fill=open, hollow=closed (no arrow)", () => {
    // State is carried by the right pane's fill, not by swapping in an arrow
    // icon — the arrow reading was rejected as too ambiguous at 14px.
    const { container, rerender } = render(<RightPanelIcon open />);
    // rect[0] = outer frame, rect[1] = right pane (the stateful part)
    const pane = container.querySelectorAll("rect")[1] as SVGElement;
    expect(pane.getAttribute("fill")).toBe("var(--color-accent)");
    rerender(<RightPanelIcon open={false} />);
    const hollow = container.querySelectorAll("rect")[1] as SVGElement;
    // No fill attribute at all — it inherits `fill="none"` from the <svg>
    // root, which is what makes the pane hollow.
    expect(hollow.getAttribute("fill")).toBeNull();
  });

  it("round-trips both states off the store", () => {
    act(() => useLayoutStore.setState({ rightPanelCollapsed: true }));
    render(<RightPanelToggle />);
    // Collapsed on mount -> first click opens.
    fireEvent.click(panelBtn());
    expect(useLayoutStore.getState().rightPanelCollapsed).toBe(false);
    // Open -> second click closes again (guards against a set-constant bug).
    fireEvent.click(panelBtn());
    expect(useLayoutStore.getState().rightPanelCollapsed).toBe(true);
  });

  it("tracks the store, not a local snapshot", () => {
    act(() => useLayoutStore.setState({ rightPanelCollapsed: false }));
    const { rerender } = render(<RightPanelToggle />);
    expect(panelBtn().getAttribute("aria-pressed")).toBe("true");
    act(() => useLayoutStore.setState({ rightPanelCollapsed: true }));
    rerender(<RightPanelToggle />);
    expect(panelBtn().getAttribute("aria-pressed")).toBe("false");
  });
});