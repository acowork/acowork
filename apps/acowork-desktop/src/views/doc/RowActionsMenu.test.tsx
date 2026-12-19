/**
 * The library row used to pin four icon buttons on its right edge; on a
 * banner-width sidebar that squeezed the name down to one glyph. The contract
 * this guards: ONE trigger in the row, the actions live behind it with their
 * labels, and each still reaches its own handler (a disabled one never does).
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { useRef } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { RowActionsMenu, type RowAction } from "./RowActionsMenu";

const TRIGGER = "doc.rowActions";

const build = (overrides: Partial<RowAction> & { disabledTrigger?: boolean } = {}) => {
  const { disabledTrigger, ...actionPatch } = overrides;
  const onSelects = [vi.fn(), vi.fn(), vi.fn(), vi.fn()];
  const actions: RowAction[] = ["new-doc", "new-dir", "edit", "delete"].map((key, i) => ({
    key,
    icon: null,
    label: key,
    onSelect: onSelects[i],
    ...actionPatch,
  }));
  render(
    <div data-testid="outside">
      <RowActionsMenu actions={actions} disabled={disabledTrigger} />
    </div>,
  );
  return onSelects;
};

const open = () => fireEvent.click(screen.getByRole("button", { name: TRIGGER }));

beforeEach(() => cleanup());

describe("RowActionsMenu", () => {
  it("renders a single trigger — the row keeps its width", () => {
    build();
    expect(screen.getAllByRole("button")).toHaveLength(1);
  });

  it("exposes every action as a labelled item once opened", () => {
    build();
    open();
    for (const label of ["new-doc", "new-dir", "edit", "delete"]) {
      expect(screen.getByRole("menuitem", { name: label })).toBeTruthy();
    }
  });

  it("routes an item to its own handler and closes", () => {
    const onSelects = build();
    open();
    fireEvent.click(screen.getByRole("menuitem", { name: "new-dir" }));
    expect(onSelects[1]).toHaveBeenCalledTimes(1);
    expect(onSelects[0]).not.toHaveBeenCalled();
    expect(screen.queryByRole("menuitem")).toBeNull();
  });

  it("a disabled item is inert", () => {
    const onSelects = build({ disabled: true });
    open();
    fireEvent.click(screen.getByRole("menuitem", { name: "delete" }));
    expect(onSelects[3]).not.toHaveBeenCalled();
  });

  it("closes on Escape and on an outside mousedown", () => {
    build();
    open();
    fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
    expect(screen.queryByRole("menuitem")).toBeNull();

    open();
    fireEvent.mouseDown(screen.getByTestId("outside"));
    expect(screen.queryByRole("menuitem")).toBeNull();
  });

  it("opens the same menu from a right-click on the row", () => {
    const onSelect = vi.fn();
    function Row() {
      const ref = useRef<HTMLDivElement>(null);
      return (
        <div ref={ref} data-testid="row">
          <RowActionsMenu
            contextTarget={ref}
            actions={[{ key: "add-to-chat", icon: null, label: "add-to-chat", onSelect }]}
          />
        </div>
      );
    }
    render(<Row />);
    fireEvent.contextMenu(screen.getByTestId("row"));
    fireEvent.click(screen.getByRole("menuitem", { name: "add-to-chat" }));
    expect(onSelect).toHaveBeenCalledTimes(1);
  });

  it("ArrowDown walks the items from the trigger", () => {
    build();
    open();
    fireEvent.keyDown(screen.getByRole("menu"), { key: "ArrowDown" });
    expect(document.activeElement).toBe(screen.getByRole("menuitem", { name: "new-dir" }));
  });
});
