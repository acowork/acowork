/**
 * SidebarEntityRow — the shared "avatar left, name over meta right" row.
 *
 * What is worth pinning here (jsdom computes no layout, so the class strings
 * ARE the contract; the cross-file geometry itself is pinned by
 * `components/user-list/sidebarRowDensity.test.ts`):
 *   - the two lines carry the entity's name and meta;
 *   - a row with no meta still reserves the meta line (no ragged list);
 *   - the selected row wears the accent wash and keeps the name legible;
 *   - with tail controls the row is not one big button: clicking an action
 *     must not also select the row.
 */
import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { SidebarEntityRow } from "./SidebarEntityRow";

describe("SidebarEntityRow", () => {
  it("renders the name on line 1 and the meta on line 2", () => {
    render(
      <SidebarEntityRow
        avatar={<span>icon</span>}
        title="ACowork"
        meta="平台主线，T2 交付"
      />,
    );
    expect(screen.getByText("ACowork")).toBeTruthy();
    expect(screen.getByText("平台主线，T2 交付")).toBeTruthy();
  });

  it("keeps the meta line's height when the entity has no meta", () => {
    const { container } = render(<SidebarEntityRow avatar={<span />} title="No meta" meta="" />);
    const metaLine = container.querySelector('[style*="min-height"]') as HTMLElement;
    expect(metaLine).toBeTruthy();
    expect(metaLine.style.minHeight).toContain("--ui-font-size");
    // Empty meta must not be announced.
    expect(screen.queryByText(/No meta/)).toBeTruthy();
    expect(container.textContent).toBe("No meta");
  });

  it("wears the solid accent wash and white name when selected", () => {
    render(<SidebarEntityRow avatar={<span />} title="Selected" selected />);
    const button = screen.getByRole("button");
    expect(button.className).toContain("bg-accent-strong/90");
    expect(screen.getByText("Selected").className).toContain("text-white");
  });

  it("keeps tail actions outside the identity button", () => {
    const onSelect = vi.fn();
    const onDelete = vi.fn();
    render(
      <SidebarEntityRow
        avatar={<span />}
        title="Library"
        onClick={onSelect}
        ariaCurrent="page"
        actions={
          <button type="button" onClick={onDelete}>
            delete
          </button>
        }
      />,
    );

    // Two buttons, not one nested inside the other.
    const [identity, action] = screen.getAllByRole("button");
    expect(identity.getAttribute("aria-current")).toBe("page");
    expect(identity.contains(action)).toBe(false);

    action.click();
    expect(onDelete).toHaveBeenCalledTimes(1);
    expect(onSelect).not.toHaveBeenCalled();
  });
});