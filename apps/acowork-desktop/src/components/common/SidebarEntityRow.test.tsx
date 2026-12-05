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

  it("wears the soft theme wash and keeps normal text when selected", () => {
    render(<SidebarEntityRow avatar={<span />} title="Selected" selected />);
    const button = screen.getByRole("button");
    expect(button.className).toContain("bg-black/[0.08]");
    // White on a light-gray wash was unreadable — selection must not recolor
    // the name (dark theme's token handles its own contrast).
    expect(screen.getByText("Selected").className).not.toContain("text-white");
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

  /**
   * The two jumps this locks out. An indicator in `trailing` sits to the LEFT
   * of the hover-revealed controls, so it slides left every time they appear;
   * and two sibling slots each take the row's `gap-3`, so a 12px hole opens
   * between the control and the indicator it is supposed to read with. One
   * cluster, indicator last, zero gap between them.
   */
  it("keeps the indicator last inside one zero-gap cluster", () => {
    render(
      <SidebarEntityRow
        avatar={<span />}
        title="Library"
        testId="doc-row"
        actions={<button type="button">more</button>}
        tail={<span data-testid="chevron" />}
      />,
    );
    const chevron = screen.getByTestId("chevron");
    const cluster = chevron.parentElement!;
    const controls = screen.getByRole("button", { name: "more" }).parentElement!;

    // the cluster is the row's last element, and the chevron is the cluster's
    expect(cluster).toBe(screen.getByTestId("doc-row").lastElementChild);
    expect(chevron).toBe(cluster.lastElementChild);
    // the controls precede it, inside the SAME box — no row gap between them
    expect(controls.parentElement).toBe(cluster);
    expect(cluster.className).not.toMatch(/gap-/);
  });

  it("keeps a row with no tail content as a single button", () => {
    render(<SidebarEntityRow avatar={<span />} title="Project" onClick={vi.fn()} />);
    expect(screen.getAllByRole("button")).toHaveLength(1);
  });
});