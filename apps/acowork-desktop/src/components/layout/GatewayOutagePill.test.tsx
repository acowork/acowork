/**
 * The gateway outage pill is the only on-screen report of
 * `gatewayStore.gatewayUnreachable` — the switcher icon that used to carry it
 * moved into the sidebar account menu. These assertions pin the three things
 * that would silently break: it appears only while unreachable, its copy
 * follows the address (loopback vs remote are different problems), and it is
 * not a second address picker.
 */
import { describe, expect, it, vi } from "vitest";
import { act, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { GatewayOutagePill } from "./GatewayOutagePill";
import { useGatewayStore } from "../../stores/gatewayStore";
import { useSettingsStore } from "../../stores/settingsStore";

const arrange = (patch: { unreachable: boolean; url: string; localState?: string }) => {
  act(() => {
    useSettingsStore.setState({ gatewayUrl: patch.url });
    useGatewayStore.setState({
      gatewayUnreachable: patch.unreachable,
      localState: (patch.localState ?? "stopped") as never,
    });
  });
};

describe("GatewayOutagePill", () => {
  it("stays hidden while the gateway answers", () => {
    arrange({ unreachable: false, url: "http://127.0.0.1:19876" });
    const { container } = render(<GatewayOutagePill />);
    expect(container.innerHTML).toBe("");
  });

  it("reports a loopback gateway that is not running", () => {
    arrange({ unreachable: true, url: "http://127.0.0.1:19876" });
    render(<GatewayOutagePill />);
    const pill = screen.getByTestId("gateway-outage-pill");
    // A non-button: switching servers lives in the account menu now, so the
    // pill must not be a second address picker.
    expect(pill.tagName).not.toBe("BUTTON");
    expect(pill.textContent).toBe("splashScreen.bannerNotRunning");
  });

  it("reports a remote gateway as down, not as unstarted", () => {
    arrange({ unreachable: true, url: "http://192.168.1.20:19876" });
    render(<GatewayOutagePill />);
    expect(screen.getByTestId("gateway-outage-pill").textContent).toBe(
      "splashScreen.bannerRemoteDown",
    );
  });
});