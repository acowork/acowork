// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { SessionCapsuleStrip } from "./SessionCapsuleStrip";

describe("SessionCapsuleStrip", () => {
  it("renders nothing with an empty item list", () => {
    const { container } = render(
      <SessionCapsuleStrip
        items={[]}
        activeId={null}
        onBack={vi.fn()}
        onSelect={vi.fn()}
        onClose={vi.fn()}
        backLabel="back"
        closeLabel={(n) => `close ${n}`}
      />,
    );
    expect(container.querySelector("[data-testid='session-capsule-strip']")).toBeNull();
  });

  it("back / select / close wire through", () => {
    const onBack = vi.fn();
    const onSelect = vi.fn();
    const onClose = vi.fn();
    render(
      <SessionCapsuleStrip
        items={[
          { id: "a", label: "Alpha" },
          { id: "b", label: "Beta" },
        ]}
        activeId="b"
        onBack={onBack}
        onSelect={onSelect}
        onClose={onClose}
        backLabel="back"
        closeLabel={(n) => `close ${n}`}
      />,
    );

    const capsules = screen.getAllByTestId("session-capsule");
    expect(capsules).toHaveLength(2);
    expect(capsules[1]!.getAttribute("data-active")).toBe("true");
    expect(capsules[1]!.className).toMatch(/bg-accent-strong/);

    fireEvent.click(screen.getByTestId("session-capsule-back"));
    expect(onBack).toHaveBeenCalledOnce();

    fireEvent.click(capsules[0]!);
    expect(onSelect).toHaveBeenCalledWith("a");

    fireEvent.click(screen.getByLabelText("close Beta"));
    expect(onClose).toHaveBeenCalledWith("b");
  });

  it("hides the native horizontal scrollbar (ScrollableTabBar contract)", () => {
    const { container } = render(
      <SessionCapsuleStrip
        items={[{ id: "a", label: "Alpha" }]}
        activeId="a"
        onBack={vi.fn()}
        onSelect={vi.fn()}
        onClose={vi.fn()}
        backLabel="back"
        closeLabel={(n) => `close ${n}`}
      />,
    );
    const scroller = container.querySelector(".overflow-x-auto");
    expect(scroller).toBeTruthy();
    expect(scroller!.className).toMatch(/\[&::-webkit-scrollbar\]:hidden/);
  });
});
