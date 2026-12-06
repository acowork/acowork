/**
 * TitleBar view-toggle buttons.
 *
 * Why this file exists:
 *   The two buttons added left of the window controls (global search, right
 *   panel toggle) are pure wiring over two stores — there is no layout math
 *   to verify, but plenty of ways to wire them wrong:
 *     1. search button calls `closeDialog` (or toggles), so the first click
 *        never opens the dialog;
 *     2. the panel button reads a *local* copy of `rightPanelCollapsed`
 *        instead of the store, so it shows the wrong icon and the RightNavBar
 *        rows disagree with the title bar;
 *     3. it sets a constant instead of flipping, so the second click is a no-op.
 *
 * What this pins: both buttons drive the same store the rest of the app
 * reads (`searchStore`, `layoutStore.rightPanelCollapsed`), and the panel
 * button round-trips across both states.
 */
import { describe, expect, it, vi, beforeEach } from "vitest";
import { act, render, screen, fireEvent } from "@testing-library/react";
import { TitleBar, RightPanelIcon } from "./TitleBar";
import { useLayoutStore } from "../../stores/layoutStore";
import { useGatewayStore } from "../../stores/gatewayStore";

// TitleBar calls getCurrentWindow() during render; jsdom has no Tauri IPC.
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    minimize: vi.fn(async () => {}),
    toggleMaximize: vi.fn(async () => {}),
    close: vi.fn(async () => {}),
  }),
}));

// The gateway menu probes URL history via fetch + Tauri invoke when it
// opens; stub both so the mounting tests stay hermetic.
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => ({})),
}));


describe("TitleBar view toggles", () => {
  beforeEach(() => {
    useLayoutStore.setState({ rightPanelCollapsed: true });
    // ADR-052: the outage chip is steady-state only; start from healthy
    // so the toggle tests below aren't coupled to a gateway outage.
    useGatewayStore.setState({ status: "connected", candidates: [] });
  });

  it("has no global search button anymore (Ctrl+Shift+F drives the palette)", () => {
    // ADR-081's dialog is temporarily hidden: its title-bar entry is gone,
    // and the key now opens the tree palette instead. The dialog itself
    // stays mounted (FileEditorPanel still opens it).
    const { container } = render(<TitleBar />);
    expect(container.querySelector('[aria-label*="Ctrl+Shift+F"]')).toBeNull();
    expect(screen.queryByRole("button", { name: /Ctrl\+Shift\+F/ })).toBeNull();
  });
});

/**
 * The title bar's shape, not its behaviour.
 *
 * This regressed for real: the gateway merge briefly split the app
 * toggles and the window controls into two sibling groups so the toggles
 * could render on macOS, and `justify-between` over three children put
 * those three toggles dead centre of the window. It reads as correct in
 * a diff and catastrophic on screen, and no button-level assertion can
 * see it — every button was still there, still wired, just in the wrong
 * place. Hence a structural assertion on the child count.
 */
describe("TitleBar layout shape", () => {
  beforeEach(() => {
    useLayoutStore.setState({ rightPanelCollapsed: true });
    useGatewayStore.setState({ status: "connected", gatewayUnreachable: false, candidates: [] });
  });

  it("keeps ONE content-row child: the wordmark is gone", () => {
    const { container } = render(<TitleBar />);
    const shell = container.firstElementChild as HTMLElement;
    // The wordmark was removed; the content row keeps exactly one flex
    // child (the right cluster). `justify-between` over a second child is
    // what once parked controls dead-centre, so the count stays pinned.
    const bar = shell.querySelector('[data-testid="titlebar-row"]') as HTMLElement;
    expect(bar).toBeTruthy();
    expect(bar.children).toHaveLength(1);
    expect(bar.children[0].querySelectorAll("button").length).toBeGreaterThan(0);
    expect(shell.textContent).not.toContain("ACowork");
  });

  it("puts the left tree's Search / + pair at the tree column's right edge", () => {
    useLayoutStore.setState({ treePalette: { open: false, mode: "search" } });
    const { container } = render(<TitleBar leftZoneWidth={240} />);
    const shell = container.firstElementChild as HTMLElement;
    const cluster = shell.querySelector<HTMLElement>('[data-testid="titlebar-tree-actions"]');
    expect(cluster).toBeTruthy();
    // Pinned to the left tree's column, not the window's left edge — that
    // column's right edge is where the L1 rows below end.
    expect(cluster!.style.width).toBe("240px");
    expect(cluster!.className).toContain("left-0");
    const buttons = cluster!.querySelectorAll("button");
    expect(buttons).toHaveLength(2);
    fireEvent.click(buttons[0]);
    expect(useLayoutStore.getState().treePalette).toEqual({ open: true, mode: "search" });
    fireEvent.click(buttons[1]);
    expect(useLayoutStore.getState().treePalette).toEqual({ open: true, mode: "create" });
  });

  it("renders no tree actions outside the tree shell", () => {
    // No leftZoneWidth = settings / hosted-app: there is no left tree, so
    // its actions must not float over the bare bar.
    const { container } = render(<TitleBar />);
    expect(container.querySelector('[data-testid="titlebar-tree-actions"]')).toBeNull();
  });

  it("keeps app toggles and OS chrome in ONE cluster, chrome last", () => {
    const { container } = render(<TitleBar />);
    const row = screen.getByTestId("titlebar-row");
    const right = row.children[0];
    const buttons = Array.from(right.querySelectorAll("button"));
    const labels = buttons.map((b) => b.getAttribute("aria-label") ?? "");
    // The gateway and appearance toggles moved out of this cluster into the
    // sidebar account menu (two nested pages). What is left is connection
    // signals plus OS window chrome, and the chrome always reads last.
    const chromeStart = labels.findIndex((l) => l === "");
    expect(chromeStart).toBeGreaterThanOrEqual(0);
    expect(labels.slice(chromeStart)).toEqual(["", "", ""]);
  });

});


describe("TitleBar window drag region", () => {
  beforeEach(() => {
    useLayoutStore.setState({ rightPanelCollapsed: true });
    useGatewayStore.setState({ status: "connected", candidates: [] });
  });

  it("is deep, so the bar's blank pixels drag and double-click to maximize", () => {
    // A BARE `data-tauri-drag-region` means "only clicks on this element
    // drag" — and the bar's own children cover it, so every blank pixel was
    // a dead zone (no drag, no double-click maximize). "deep" makes the
    // whole subtree draggable; Tauri's script still blocks real buttons.
    const { container } = render(<TitleBar />);
    expect(container.querySelector("[data-tauri-drag-region]")).toBeTruthy();
    expect(
      container.querySelector("[data-tauri-drag-region]")?.getAttribute("data-tauri-drag-region"),
    ).toBe("deep");
  });
});
