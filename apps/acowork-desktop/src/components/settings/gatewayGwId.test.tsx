/**
 * The Gateway's machine id (ADR-136: the machine-scoped gateway identity that
 * replaces "connection mode + address" as the thing that tells one Gateway
 * from another) must be visible in the connection card, whatever address the
 * Desktop reached the Gateway at.
 *
 * What this pins:
 *   1. The row renders for a loopback address, a LAN address and a relay
 *      device domain alike — it is a property of the Gateway we are talked
 *      to, not of a connection mode. There is no transport-kind radio and no
 *      separate relay entry left: one address field, and the mode follows it.
 *   2. It reports the id the Gateway returned, and an em-dash when the
 *      Gateway has none.
 *   3. The help trigger shows the stock `Tooltip` on hover — not an inline
 *      expander, not a click popup, not a toast — with content that depends
 *      on whether the Gateway has an id, and it never reflows the row.
 *
 * Why rendered DOM rather than source scanning:
 *   The regression is a conditional-render bug. `GatewayTab` renders under
 *   jsdom, so assert on what a user would actually see.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useSettingsStore } from "../../stores/settingsStore";
import { useGatewayStore } from "../../stores/gatewayStore";
import { GatewayTab } from "./SettingsPage";

const GW_ID = "0f1e2d3c-4b5a-4678-9abc-def012345678";
const LOOPBACK_URL = "http://127.0.0.1:19876";
const LAN_URL = "http://10.0.0.5:19876";
const RELAY_URL = `https://${GW_ID}.relay.example.com`;

/** The row is labelled by the i18n string "Device ID" (en.json
 *  `settings.relayGwId`), so tests match the rendered label rather than a
 *  testid the production code has no reason to carry. */
const deviceIdRow = () => screen.getByText(/^Device ID:/);

beforeEach(() => {
  useSettingsStore.setState({
    gatewayMode: "local",
    gatewayUrl: LOOPBACK_URL,
  });
  useGatewayStore.setState({ status: "connected" });
});

afterEach(async () => {
  // `GatewayTab` fires `fetchAll` on mount, whose node-fetch `finally` calls
  // `setNodesLoading(false)`. Tests that assert synchronously exit before
  // that promise settles, so it lands *after* the environment is torn down
  // and surfaces as an unhandled rejection ("window is not defined" from
  // React trying to update an unmounted tree). Drain the microtask queue
  // before cleanup so every test — not just the ones that happen to await —
  // lets the in-flight fetches finish against a live environment.
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
  cleanup();
  vi.restoreAllMocks();
});

function mockRelayStatus(gwId: string | null) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = String(input);
    // ADR-136: the machine id comes from the PUBLIC /api/status projection,
    // not from the relay tunnel's own endpoint.
    if (url.endsWith("/api/status")) {
      return new Response(JSON.stringify({ gw_id: gwId ?? "" }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    }
    // Everything else the tab pulls (agents, nodes, health) plus the address
    // picker's probes — empty.
    return new Response("[]", {
      status: 200,
      headers: { "Content-Type": "application/json" } });
  });
}

describe("gw-id visibility", () => {
  /** ADR-136: passed as an ADDRESS — the mode is derived from it. */
  const topologies = [
    ["a loopback address", LOOPBACK_URL],
    ["a LAN address", LAN_URL],
    ["a relay device domain", RELAY_URL],
  ] as const;

  it.each(topologies)("shows the row for %s", async (_label, url) => {
    mockRelayStatus(GW_ID);
    useSettingsStore.setState({ gatewayUrl: url });
    render(<GatewayTab />);

    // The regression: this row did not exist outside relay mode at all.
    await waitFor(() => expect(deviceIdRow()?.textContent).toContain(GW_ID));
    expect(useSettingsStore.getState().gatewayUrl).toBe(url);
  });

  it("shows an em-dash when the Gateway has no device id", async () => {
    mockRelayStatus(null);
    render(<GatewayTab />);

    await waitFor(() => expect(deviceIdRow().textContent).toContain("—"));
    expect(deviceIdRow().textContent).not.toContain(GW_ID);
  });

  it("keeps the row when the Gateway is unreachable", async () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("ECONNREFUSED"));
    render(<GatewayTab />);

    // The row is part of the relay section's always-on chrome, not of the
    // connection status — it must not disappear because a fetch failed.
    await waitFor(() => expect(deviceIdRow()).toBeTruthy());
  });
});

describe("gw-id help", () => {
  beforeEach(() => { vi.useFakeTimers({ shouldAdvanceTime: true }); });
  afterEach(() => { vi.useRealTimers(); });

  /** The stock `Tooltip` on a hover trigger — the same hint surface every
   *  other hint in the app uses. Not a click popup, not a toast, and never
   *  inline: the row's own DOM must not change shape when help opens (the
   *  inline-expander version reflowed the two label/value lines above it). */
  // `Tooltip` has a 400ms show delay by default, so fake timers drive the
  // reveal instead of a real wait.
  const triggerEl = () =>
    screen.getByRole("button", { name: /what is the device id for/i }).parentElement!;

  const hoverHelp = () => {
    fireEvent.mouseEnter(triggerEl());
    act(() => { vi.advanceTimersByTime(500); });
  };

  const unhoverHelp = () => {
    fireEvent.mouseLeave(triggerEl());
    act(() => { vi.advanceTimersByTime(500); });
  };

  /** `Tooltip` renders through `createPortal` to `document.body`, so it is
   *  not inside the settings card. `.fixed` is the portal wrapper; the tip
   *  itself is the child. */
  const tip = (needle: RegExp) => screen.getByText(needle);

  it("explains the pairing address when an id exists", async () => {
    mockRelayStatus(GW_ID);
    render(<GatewayTab />);
    await waitFor(() => expect(deviceIdRow()?.textContent).toContain(GW_ID));

    const rowBefore = deviceIdRow().innerHTML;
    hoverHelp();

    const text = tip(/Remote-access device id/).textContent ?? "";
    expect(text).toContain(`https://${GW_ID}.<relay-domain>`);
    // No "how to create" instructions — there is nothing to create.
    expect(text).not.toContain("relay_identity.json");
    // The row's own content is untouched — help never reflows the card.
    expect(deviceIdRow().innerHTML).toBe(rowBefore);
  });

  it("explains how to get an id when the Gateway has none", async () => {
    mockRelayStatus(null);
    render(<GatewayTab />);
    await waitFor(() => expect(deviceIdRow().textContent).toContain("—"));

    hoverHelp();

    const text = tip(/No device id yet/).textContent ?? "";
    // The hint points at the config-file way of enabling the tunnel —
    // that is the path the README documents, and the one an operator
    // can actually take without hand-crafting a request body.
    expect(text).toContain("gateway.toml");
    expect(text).toContain("[relay]");
    expect(text).toContain("relay_identity.json");
  });

  it("is a hover hint, not a click popup", async () => {
    mockRelayStatus(GW_ID);
    render(<GatewayTab />);
    await waitFor(() => expect(deviceIdRow()).toBeTruthy());

    // A click alone must NOT open it — this is what separates the stock
    // tooltip from the hand-rolled click popup it replaced.
    fireEvent.click(screen.getByRole("button", { name: /what is the device id for/i }));
    expect(screen.queryByText(/Remote-access device id/)).toBeNull();

    hoverHelp();
    expect(tip(/Remote-access device id/)).toBeTruthy();
  });

  it("hides again on mouse leave", async () => {
    mockRelayStatus(GW_ID);
    render(<GatewayTab />);
    await waitFor(() => expect(deviceIdRow()).toBeTruthy());

    hoverHelp();
    expect(tip(/Remote-access device id/)).toBeTruthy();

    unhoverHelp();
    expect(screen.queryByText(/Remote-access device id/)).toBeNull();
  });
});
