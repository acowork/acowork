// Shared bootstrap for the L3 scenario pages.
//
// The one rule: the scenarios seed STORES and stub HTTP, they never mock the
// modules under test. What the four cases are about (store timing, real
// layout) only exists when the real stores run — so the only fake in here is
// the Gateway wire boundary, which is the same line the smoke suite's wire
// mock draws.
import type { ReactNode } from "react";
import ReactDOM from "react-dom/client";
import { useSettingsStore } from "../../src/stores/settingsStore";

/**
 * Point every store at the stubbed Gateway.
 *
 * `e2e/gateway-stub.ts` answers `/__gw/**` through Playwright's request
 * interception, so it is same-origin (no CORS, no port to isolate from a live
 * Gateway) and
 * the dev server never sees those requests. `gatewayMode: "remote"` keeps
 * loopback-only code paths (spawn a local Gateway, reveal a file in the OS
 * file manager) out of the way — none of these cases has a local Gateway.
 */
export function stubGatewayOrigin(): void {
  useSettingsStore.setState({
    gatewayUrl: `${location.origin}/__gw`,
    gatewayMode: "remote",
  });
}

export function mount(node: ReactNode): void {
  ReactDOM.createRoot(document.getElementById("root")!).render(node);
}

/** Highest `seq` the fixture rows carry, for the store's window counters. */
export function windowOf(rows: unknown[]) {
  return {
    older: [],
    tail: rows,
    total: rows.length,
    firstPos: 0,
    lastPos: rows.length - 1,
    loadingOlder: false,
    loadingNewer: false,
    pendingLocateSeq: null,
  };
}
