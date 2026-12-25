/**
 * The one title-bar alert slot: the worst alert in the pill, the rest behind
 * the dropdown. Listing/ordering is `lib/alerts/titleBarAlerts.test.ts`; this
 * file pins the rendering contract — nothing when healthy, the right repair
 * command per state, and the `+N` → panel path so a second alert is never
 * invisible.
 */
import { describe, expect, it, vi, beforeEach } from "vitest";
import { act, render, screen, fireEvent, waitFor } from "@testing-library/react";

const invoke = vi.fn(async () => ({}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { TitleBarAlerts } from "./TitleBarAlerts";
import { useChatStore } from "../../stores/chatStore";
import { useGatewayStore } from "../../stores/gatewayStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useStatusBarStore } from "../../stores/statusBarStore";

const arrange = (patch: {
  connection?: string;
  unreachable?: boolean;
  statusMessage?: string;
}) => {
  act(() => {
    useChatStore.setState({
      effectiveConnection: patch.connection ?? "connected",
      staleSince: null,
    });
    useGatewayStore.setState({
      status: "connected",
      gatewayUnreachable: patch.unreachable ?? false,
      localState: "running",
    });
    useSettingsStore.setState({ gatewayUrl: "http://127.0.0.1:19876" });
    useStatusBarStore.setState({
      message: patch.statusMessage ?? "",
      visible: Boolean(patch.statusMessage),
      type: "error",
    });
  });
};

describe("TitleBarAlerts", () => {
  beforeEach(() => {
    invoke.mockClear();
    arrange({});
  });

  it("renders nothing while the connection is healthy", () => {
    const { container } = render(<TitleBarAlerts />);
    expect(container.firstChild).toBeNull();
  });

  it("stays silent on the boot race: idle MQTT while the Gateway answers", () => {
    arrange({ connection: "idle" });
    const { container } = render(<TitleBarAlerts />);
    expect(container.firstChild).toBeNull();
  });

  it("bootstraps the Rust client on `idle` via connect_mqtt", async () => {
    arrange({ connection: "idle" });
    act(() => {
      useGatewayStore.setState({ status: "disconnected" });
    });
    render(<TitleBarAlerts />);
    fireEvent.click(screen.getByTestId("title-bar-alerts-connect"));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("connect_mqtt"));
  });

  it("rebuilds the client on `disconnected` via force_reconnect_mqtt", async () => {
    arrange({ connection: "disconnected" });
    render(<TitleBarAlerts />);
    fireEvent.click(screen.getByTestId("title-bar-alerts-reconnect"));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("force_reconnect_mqtt"));
  });

  it("counts down to the watchdog's forced reconnect instead of offering a button", () => {
    arrange({ connection: "stale" });
    act(() => {
      useChatStore.setState({ staleSince: Date.now() });
    });
    render(<TitleBarAlerts />);
    expect(screen.getByTestId("title-bar-alerts-countdown")).toBeTruthy();
    expect(screen.queryByTestId("title-bar-alerts-reconnect")).toBeNull();
  });

  it("hides the extra alerts behind +N and lists them on click", () => {
    arrange({ unreachable: true, connection: "disconnected" });
    render(<TitleBarAlerts />);
    expect(screen.getByTestId("title-bar-alerts-more").textContent).toBe("+1");
    expect(screen.queryByTestId("title-bar-alerts-panel")).toBeNull();

    fireEvent.click(screen.getByTestId("title-bar-alerts-toggle"));
    const panel = screen.getByTestId("title-bar-alerts-panel");
    expect(panel.textContent).toContain("splashScreen.bannerNotRunning");
    expect(panel.textContent).toContain("chatPanel.connectionBanner.disconnected");
  });

  it("keeps the panel open when the click lands inside it", () => {
    // The panel is portalled to <body>, so it is NOT a DOM descendant of the
    // trigger — a outside-click check that only looks at the trigger closes
    // the menu before a row's copy / action button ever receives its click.
    arrange({ unreachable: true, connection: "disconnected" });
    render(<TitleBarAlerts />);
    fireEvent.click(screen.getByTestId("title-bar-alerts-toggle"));
    fireEvent.pointerDown(screen.getByTestId("title-bar-alerts-panel"));
    expect(screen.getByTestId("title-bar-alerts-panel")).toBeTruthy();
  });

  it("closes the panel on a click outside it", () => {
    arrange({ unreachable: true, connection: "disconnected" });
    render(<TitleBarAlerts />);
    fireEvent.click(screen.getByTestId("title-bar-alerts-toggle"));
    fireEvent.pointerDown(document.body);
    expect(screen.queryByTestId("title-bar-alerts-panel")).toBeNull();
  });

  it("drops the whole slot when the last alert clears while the panel is open", () => {
    arrange({ unreachable: true });
    const { container } = render(<TitleBarAlerts />);
    fireEvent.click(screen.getByTestId("title-bar-alerts-toggle"));
    expect(screen.getByTestId("title-bar-alerts-panel")).toBeTruthy();

    act(() => {
      useGatewayStore.setState({ gatewayUnreachable: false });
    });
    expect(container.firstChild).toBeNull();
    expect(screen.queryByTestId("title-bar-alerts-panel")).toBeNull();
  });
});
