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

const panelBtn = () =>
  screen.getByRole("button", { name: /Right Panel/i });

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

  it("panel button round-trips both states off the store", () => {
    render(<TitleBar />);
    const set = useLayoutStore.getState().setRightPanelCollapsed;
    // Collapsed on mount -> first click opens.
    fireEvent.click(panelBtn());
    expect(useLayoutStore.getState().rightPanelCollapsed).toBe(false);
    // Open -> second click closes again (guards against a set-constant bug).
    act(() => set(false));
    fireEvent.click(panelBtn());
    expect(useLayoutStore.getState().rightPanelCollapsed).toBe(true);
  });

  it("panel glyph shows fill=open, hollow=closed (no arrow)", () => {
    // State is carried by the right pane's fill, not by swapping in an arrow
    // icon — the arrow reading was rejected as too ambiguous at 14px.
    const { container, rerender } = render(<RightPanelIcon open />);
    // rect[0] = outer frame, rect[1] = right pane (the stateful part)
    const pane = (container.querySelectorAll("rect")[1] as SVGElement);
    expect(pane.getAttribute("fill")).toBe("var(--color-accent)");
    rerender(<RightPanelIcon open={false} />);
    const hollow = (container.querySelectorAll("rect")[1] as SVGElement);
    // No fill attribute at all — it inherits `fill="none"` from the <svg>
    // root, which is what makes the pane hollow. Asserting the *absence*
    // rather than a literal "none" keeps the test honest about the markup.
    expect(hollow.getAttribute("fill")).toBeNull();
  });

  it("panel button tracks the store, not a local snapshot", () => {
    // RightNavBar / RightPanel can collapse the panel on their own; the
    // title-bar icon must follow without the user having re-rendered it.
    act(() => useLayoutStore.setState({ rightPanelCollapsed: false }));
    const { rerender } = render(<TitleBar />);
    expect(panelBtn().getAttribute("aria-pressed")).toBe("true");
    act(() => useLayoutStore.setState({ rightPanelCollapsed: true }));
    rerender(<TitleBar />);
    expect(panelBtn().getAttribute("aria-pressed")).toBe("false");
  });
});

/**
 * The Gateway outage signal is mounted by TitleBar. Worth pinning here
 * because the wiring is invisible in either file alone: TitleBar only
 * renders it because it imports GatewaySwitcherMenu, and it only appears
 * because AppLayout gates the whole post-boot tree on `gatewayReady`. A
 * dropped import would silently leave the app with no outage indicator
 * at all.
 *
 * The trigger moved from a second button next to the wordmark into the
 * gateway switcher's own trigger (one control, two shapes) — so these
 * assertions are now scoped by `aria-label`, which is the one thing the
 * two shapes do not share.
 */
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

  it("keeps app toggles and OS chrome in ONE cluster, toggle-side first", () => {
    const { container } = render(<TitleBar />);
    const row = screen.getByTestId("titlebar-row");
    const right = row.children[0];
    const buttons = Array.from(right.querySelectorAll("button"));
    const labels = buttons.map((b) => b.getAttribute("aria-label") ?? "");
    // Order matters: which Gateway am I on is more fundamental than the
    // search index that belongs to it, and OS window chrome reads last.
    const idx = (re: RegExp) => labels.findIndex((l) => re.test(l));
    const gw = idx(/Gateway|网关|閘道|ゲートウェイ|게이트웨이/);
    const panel = idx(/Right Panel|右侧面板|右側面板|右パネル|오른쪽/);
    const chrome = idx(/^$/); // window buttons carry no aria-label
    expect(gw).toBeGreaterThanOrEqual(0);
    expect(gw).toBeLessThan(panel);
    expect(panel).toBeLessThan(chrome);
  });

  it("puts the appearance icon right after the gateway icon", () => {
    // The appearance menu is the Gateway menu's neighbour, not a
    // separate island: the two popovers must read as one cluster. Its
    // position is between the Gateway trigger and the search toggle.
    const { container } = render(<TitleBar />);
    const row = screen.getByTestId("titlebar-row");
    const right = row.children[0];
    const labels = Array.from(right.querySelectorAll("button")).map(
      (b) => b.getAttribute("aria-label") ?? "",
    );
    const idx = (re: RegExp) => labels.findIndex((l) => re.test(l));
    const gw = idx(/Gateway|网关|閘道|ゲートウェイ|게이트웨이/);
    const appearance = idx(/Appearance|外观|外觀|外観|외관/);
    const panel = idx(/Right Panel|右侧面板|右側面板|右パネル|오른쪽/);
    expect(appearance).toBeGreaterThan(gw);
    expect(appearance).toBeLessThan(panel);
  });
});

describe("TitleBar Gateway outage pill", () => {
  beforeEach(() => {
    useLayoutStore.setState({ rightPanelCollapsed: true });
    useGatewayStore.setState({ status: "disconnected", gatewayUnreachable: true, candidates: [] });
    vi.stubGlobal("fetch", vi.fn(() => Promise.reject(new Error("down"))));
  });

  it("mounts the pill on a steady-state gateway drop", () => {
    render(<TitleBar />);
    expect(screen.getByRole("button", { expanded: false, name: /Gateway Status/ })).toBeTruthy();
  });

  it("renders no pill while the gateway is healthy", () => {
    act(() => useGatewayStore.setState({ status: "connected", gatewayUnreachable: false }));
    const { container } = render(<TitleBar />);
    // Scoped to the pill by name, not to `aria-expanded` in general: the
    // title bar also hosts the search / right-panel toggles.
    expect(
      container.querySelector('[aria-label="Gateway Status"]'),
    ).toBeNull();
  });

  it("stays on the title bar until recovery clears the signal, never auto-hides", () => {
    const { rerender } = render(<TitleBar />);
    expect(screen.queryByRole("button", { expanded: false, name: /Gateway Status/ })).toBeTruthy();
    // Recovery clears it — the connectivity module drops the
    // `gatewayUnreachable` signal on the MQTT rise; nothing else does.
    act(() => useGatewayStore.setState({ gatewayUnreachable: false }));
    rerender(<TitleBar />);
    expect(screen.queryByRole("button", { expanded: false, name: /Gateway Status/ })).toBeNull();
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
