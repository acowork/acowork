/**
 * Boot-race guard for the input placeholder.
 *
 * `effectiveConnection === "idle"` means "no Rust MQTT client exists yet".
 * On Desktop start the Gateway is already answering (SplashScreen probed
 * it) and the client is created a few milliseconds later — the window used
 * to render "Gateway 未连接" for a frame. The placeholder must not claim
 * an outage the Gateway-probe says is not happening.
 */
import { describe, expect, it } from "vitest";
import { getInputPlaceholderKey } from "./ChatPanel";

describe("getInputPlaceholderKey boot race", () => {
  it("idle + Gateway connected is the boot race, not an outage", () => {
    expect(getInputPlaceholderKey("connected", "idle", false, false)).toBe("inputMessage");
    expect(getInputPlaceholderKey("connected", "idle", true, false)).toBe("inputParams");
  });

  it("idle with the Gateway down still says so", () => {
    expect(getInputPlaceholderKey("disconnected", "idle", false, false)).toBe(
      "inputGatewayDisconnected",
    );
  });

  it("disconnected stays an outage regardless of the Gateway probe", () => {
    expect(getInputPlaceholderKey("connected", "disconnected", false, false)).toBe(
      "inputGatewayDisconnected",
    );
  });
});
