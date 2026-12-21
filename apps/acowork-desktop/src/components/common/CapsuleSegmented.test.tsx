/**
 * CapsuleSegmented — the markup IS the spec: a track that holds the options,
 * the current one marked as a raised pill, and semantics chosen by the host
 * (tab / radio / toggle) so every migrated site keeps the role its callers
 * and tests already query by.
 */
import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { CapsuleSegmented } from "./CapsuleSegmented";

const ITEMS = [
  { key: "inherit", label: "Inherit" },
  { key: "private", label: "Private" },
  { key: "custom", label: "Custom" },
] as const;

describe("CapsuleSegmented", () => {
  it("renders every option inside one capsule track and marks the current one", () => {
    render(
      <CapsuleSegmented
        items={ITEMS}
        value="private"
        onChange={() => {}}
        ariaLabel="mode"
        semantics="radio"
      />,
    );
    const track = screen.getByRole("radiogroup", { name: "mode" });
    // The track is the capsule; the options are its only children.
    expect(track.className).toContain("rounded-full");
    expect(track.querySelectorAll("button")).toHaveLength(3);
    expect(screen.getByRole("radio", { name: "Private" }).getAttribute("aria-checked")).toBe("true");
    expect(screen.getByRole("radio", { name: "Inherit" }).getAttribute("aria-checked")).toBe("false");
  });

  it("reports the clicked key", () => {
    const onChange = vi.fn();
    render(
      <CapsuleSegmented items={ITEMS} value="inherit" onChange={onChange} ariaLabel="mode" semantics="radio" />,
    );
    fireEvent.click(screen.getByRole("radio", { name: "Custom" }));
    expect(onChange).toHaveBeenCalledWith("custom");
  });

  it("keeps the role family the host asked for", () => {
    const { rerender } = render(
      <CapsuleSegmented items={ITEMS} value="inherit" onChange={() => {}} ariaLabel="s" semantics="tab" />,
    );
    expect(screen.getByRole("tablist", { name: "s" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "Inherit" }).getAttribute("aria-selected")).toBe("true");

    rerender(
      <CapsuleSegmented items={ITEMS} value="inherit" onChange={() => {}} ariaLabel="s" semantics="toggle" />,
    );
    expect(screen.getByRole("group", { name: "s" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Inherit" }).getAttribute("aria-pressed")).toBe("true");
  });

  it("disables the whole group when the host is read-only", () => {
    const onChange = vi.fn();
    render(
      <CapsuleSegmented
        items={ITEMS}
        value="inherit"
        onChange={onChange}
        ariaLabel="mode"
        semantics="radio"
        disabled
      />,
    );
    const option = screen.getByRole("radio", { name: "Private" }) as HTMLButtonElement;
    expect(option.disabled).toBe(true);
    fireEvent.click(option);
    expect(onChange).not.toHaveBeenCalled();
  });

  it("gives the current pill a dark-scope fill that differs from its light one", () => {
    // The dark track is `white/8` (~15–23% lightness); a `panel-block` pill
    // (16.7%) is the same colour, so the selection vanished in dark mode.
    render(<CapsuleSegmented items={ITEMS} value="inherit" onChange={() => {}} ariaLabel="mode" />);
    const active = screen.getByRole("tab", { name: "Inherit" }).className;
    expect(active).toMatch(/dark:bg-panel-inset/);
  });

  it("shares the track width when grow is set", () => {
    render(
      <CapsuleSegmented items={ITEMS} value="inherit" onChange={() => {}} ariaLabel="mode" semantics="radio" grow />,
    );
    expect((screen.getByRole("radio", { name: "Private" }).className || "").includes("flex-1")).toBe(true);
  });

  it("never breaks an option label onto a second line", () => {
    // A squeezed third (中文 "自定义" in a narrow settings panel) used to wrap
    // inside the h-6 pill; nowrap keeps the label whole and lets the item keep
    // its min-content width.
    render(<CapsuleSegmented items={ITEMS} value="inherit" onChange={() => {}} ariaLabel="mode" grow />);
    for (const label of ["Inherit", "Private", "Custom"]) {
      expect(screen.getByRole("tab", { name: label }).className).toMatch(/whitespace-nowrap/);
    }
  });
});
