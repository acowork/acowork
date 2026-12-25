/**
 * The title bar has ONE alert slot (see TitleBarAlerts). What this pins:
 *   - nothing is emitted while the connection is healthy or merely dialling;
 *   - the boot race (MQTT `idle` while the Gateway already answers) is silent;
 *   - an outage outranks a stuck MQTT link, and equal ranks keep source order;
 *   - `stale` carries the countdown deadline the pill counts down to;
 *   - `disconnected` and `idle` keep their DIFFERENT repairs
 *     (`force_reconnect_mqtt` vs `connect_mqtt`) — swapping them is the old
 *     dead-button P0-7 bug.
 */
import { describe, expect, it } from "vitest";
import {
  collectTitleBarAlerts,
  type TitleBarAlertSnapshot,
} from "./titleBarAlerts";

const t = (key: string) => key;

const base: TitleBarAlertSnapshot = {
  effectiveConnection: "connected",
  staleSince: null,
  gatewayStatus: "connected",
  gatewayUnreachable: false,
  gatewayUrl: "http://127.0.0.1:19876",
  localState: "running",
  statusVisible: false,
  statusMessage: "",
  statusType: "info",
};

const collect = (patch: Partial<TitleBarAlertSnapshot>) =>
  collectTitleBarAlerts({ ...base, ...patch }, t, 30_000);

describe("collectTitleBarAlerts", () => {
  it("is empty while the connection is healthy", () => {
    expect(collect({})).toEqual([]);
  });

  it("stays silent while a dial is merely in flight", () => {
    for (const state of ["connecting", "reconnecting"] as const) {
      expect(collect({ effectiveConnection: state, staleSince: Date.now() })).toEqual([]);
    }
  });

  it("stays silent on the boot race: idle MQTT while the Gateway answers", () => {
    expect(collect({ effectiveConnection: "idle", gatewayStatus: "connected" })).toEqual([]);
  });

  it("keeps the two repairs apart", () => {
    expect(collect({ effectiveConnection: "disconnected" })[0].action).toBe("reconnect");
    expect(
      collect({ effectiveConnection: "idle", gatewayStatus: "disconnected" })[0].action,
    ).toBe("connect");
  });

  it("carries the countdown deadline on stale", () => {
    const since = 1_000;
    const [alert] = collect({ effectiveConnection: "stale", staleSince: since });
    expect(alert.id).toBe("connection-stale");
    expect(alert.countdownAt).toBe(since + 30_000);
    expect(alert.action).toBeUndefined();
  });

  it("puts the outage ahead of the MQTT link and the status message", () => {
    const alerts = collect({
      gatewayUnreachable: true,
      effectiveConnection: "stale",
      staleSince: 0,
      statusVisible: true,
      statusMessage: "boom",
      statusType: "warning",
    });
    expect(alerts.map((a) => a.id)).toEqual([
      "gateway-unreachable",
      "connection-stale",
      "status-message",
    ]);
  });

  it("reads the outage copy off the address", () => {
    expect(collect({ gatewayUnreachable: true })[0].label).toBe("splashScreen.bannerNotRunning");
    expect(
      collect({ gatewayUnreachable: true, localState: "starting" })[0].label,
    ).toBe("splashScreen.bannerStarting");
    expect(
      collect({ gatewayUnreachable: true, gatewayUrl: "https://relay.example.com" })[0].label,
    ).toBe("splashScreen.bannerRemoteDown");
  });
});
