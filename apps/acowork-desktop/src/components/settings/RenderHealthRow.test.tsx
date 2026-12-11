/**
 * The render-health switch is the on/off control for the monitor; the
 * title-bar capsule is the verdict it produces.
 */
import { describe, it, expect, beforeEach } from "vitest";
import { act, render, screen } from "@testing-library/react";
import { resetRenderHealth } from "../../lib/renderHealth";
import { RenderHealthRow } from "./RenderHealthRow";

describe("RenderHealthRow", () => {
  beforeEach(() => {
    resetRenderHealth();
  });

  it("renders the switch, off by default", () => {
    render(<RenderHealthRow />);
    const sw = screen.getByRole("switch") as HTMLInputElement;
    expect(sw.checked).toBe(false);
  });

  it("turns the monitor on when the switch is flipped", () => {
    render(<RenderHealthRow />);
    const sw = screen.getByRole("switch") as HTMLInputElement;
    act(() => {
      sw.click();
    });
    expect((screen.getByRole("switch") as HTMLInputElement).checked).toBe(true);
  });
});
