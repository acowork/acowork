/**
 * The pane registry behind "a shell tab that renders nothing" (ADR-130 §7.3).
 *
 * It exists to answer a question the session table cannot: the PTY is healthy
 * and bytes are flowing, but has anything actually drawn them? A counter
 * rather than a boolean because a remount overlaps the new pane's mount with
 * the old pane's cleanup, in an order React does not promise.
 */
import { beforeEach, describe, expect, it } from "vitest";
import {
  __resetShellPanesForTests,
  hasTerminalPane,
  markTerminalPaneMounted,
  markTerminalPaneUnmounted,
} from "./shellPanes";

beforeEach(() => __resetShellPanesForTests());

describe("terminal pane registry", () => {
  it("knows nothing about a node it has never seen", () => {
    expect(hasTerminalPane("node-1")).toBe(false);
  });

  it("reports a mounted pane, and forgets it on unmount", () => {
    markTerminalPaneMounted("node-1");
    expect(hasTerminalPane("node-1")).toBe(true);
    markTerminalPaneUnmounted("node-1");
    expect(hasTerminalPane("node-1")).toBe(false);
  });

  it("survives a remount whose unmount arrives after the next mount", () => {
    // The order a reconnect produces: mount, mount, unmount (old), unmount.
    markTerminalPaneMounted("node-1");
    markTerminalPaneMounted("node-1");
    markTerminalPaneUnmounted("node-1");
    // A boolean would now say "nothing is rendering" while a pane is on screen
    // — and the watchdog would warn about a healthy tab.
    expect(hasTerminalPane("node-1")).toBe(true);
    markTerminalPaneUnmounted("node-1");
    expect(hasTerminalPane("node-1")).toBe(false);
  });

  it("keeps nodes apart", () => {
    markTerminalPaneMounted("node-1");
    expect(hasTerminalPane("node-2")).toBe(false);
    markTerminalPaneUnmounted("node-2"); // unmount of a pane from a previous page load
    expect(hasTerminalPane("node-1")).toBe(true);
  });
});