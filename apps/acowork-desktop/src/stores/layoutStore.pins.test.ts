// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// The Chat section's pin expiry. Why it needs its own check: a pin is
// invisible when it works and invisible when it fails — rows would either
// never leave the strip (nobody notices, the section quietly stops meaning
// "what needs me") or leave immediately (which is the bug pins exist to fix).
import { describe, expect, it, vi } from "vitest";
import {
  CONVERSATION_PIN_MS,
  SESSION_TS_MS,
  activeRecently,
  livePinnedIds,
  loadConversationPins,
  useLayoutStore,
} from "./layoutStore";

const fresh = () => Date.now();
const expired = () => Date.now() - CONVERSATION_PIN_MS - 1;

describe("activeRecently", () => {
  // The unit trap: session rows carry unix SECONDS, every clock here is
  // milliseconds. Reading the raw value as ms would put every session in
  // January 1970 (never active); multiplying twice would put it in the year
  // 58000 (always active). Both fail silently, so pin both directions.
  it("reads the wire stamp as seconds", () => {
    const now = fresh();
    expect(activeRecently(Math.floor(now / SESSION_TS_MS), now)).toBe(true);
  });

  it("drops a session whose last row is older than the window", () => {
    const now = fresh();
    const stale = Math.floor((now - CONVERSATION_PIN_MS - 1000) / SESSION_TS_MS);
    expect(activeRecently(stale, now)).toBe(false);
  });

  it("treats a missing or unusable stamp as no activity", () => {
    // 0 = "never spoke" (the backend's zero value), not "spoke in 1970".
    expect(activeRecently(0, fresh())).toBe(false);
    expect(activeRecently(Number.NaN, fresh())).toBe(false);
    expect(activeRecently(-5, fresh())).toBe(false);
  });
});

describe("livePinnedIds", () => {
  it("keeps a pin inside the TTL and drops it after", () => {
    const now = fresh();
    const pins = { "agent:a": now - 1000 };
    expect(livePinnedIds(pins, "agent:", now)).toEqual(new Set(["a"]));
    expect(livePinnedIds(pins, "agent:", now + CONVERSATION_PIN_MS)).toEqual(new Set());
  });

  it("separates agents from groups by key prefix", () => {
    const now = fresh();
    const pins = { "agent:a": now, "group:g1": now };
    expect(livePinnedIds(pins, "agent:", now)).toEqual(new Set(["a"]));
    expect(livePinnedIds(pins, "group:", now)).toEqual(new Set(["g1"]));
  });

  it("does not confuse a prefix with a longer id containing it", () => {
    const now = fresh();
    // `agent:agentX` must not leak into the `agent:` set as `agentX`… it
    // must, but the slice must be the whole remainder, not the first char.
    expect(livePinnedIds({ "agent:agentX": now }, "agent:", now)).toEqual(new Set(["agentX"]));
  });
});

describe("pinConversation", () => {
  it("stamps the key and prunes what already expired", () => {
    useLayoutStore.setState({
      conversationPins: { "agent:old": expired(), "agent:a": fresh() },
    });
    useLayoutStore.getState().pinConversation("group:g1");

    const pins = useLayoutStore.getState().conversationPins;
    expect(pins["group:g1"]).toBeGreaterThan(0);
    expect(pins["agent:a"]).toBeGreaterThan(0);
    // Pruned on write, so the map cannot grow for the life of the window.
    expect(pins["agent:old"]).toBeUndefined();
  });
});

// The bug these cover: the strip's other two inputs (busy, unread) are live
// only, so a memory-only pin meant a restart came back holding just the last
// bot — the whole point of the 24h window is that it outlives the process.
describe("pin persistence", () => {
  it("writes through, so a boot reads the same set back", () => {
    localStorage.clear();
    const { pinConversation } = useLayoutStore.getState();
    pinConversation("agent:a");
    pinConversation("group:g1");

    const stored = JSON.parse(localStorage.getItem("acowork.conversationPins")!);
    expect(Object.keys(stored).sort()).toEqual(["agent:a", "group:g1"]);
    expect(loadConversationPins()).toEqual(stored);
  });

  it("drops a pin whose window closed while the app was shut", () => {
    localStorage.setItem(
      "acowork.conversationPins",
      JSON.stringify({ "agent:old": expired(), "agent:a": fresh() }),
    );
    const pins = loadConversationPins();
    expect(pins["agent:old"]).toBeUndefined();
    expect(livePinnedIds(pins, "agent:", Date.now())).toEqual(new Set(["a"]));
  });

  it("degrades to no pins rather than a boot failure", () => {
    localStorage.setItem("acowork.conversationPins", "{not json");
    expect(loadConversationPins()).toEqual({});
    localStorage.setItem("acowork.conversationPins", JSON.stringify([1, 2]));
    expect(loadConversationPins()).toEqual({});
  });

  // The claim the fix makes is about BOOT, not about the loader being right:
  // a fresh module (what the next launch gets) must come up holding the pins
  // the last session wrote. Last in the file because it resets the module
  // registry — every test above still holds the original store instance.
  it("starts a fresh store with the pins the last session left", async () => {
    localStorage.clear();
    const written = { "agent:a": Date.now(), "group:g1": Date.now() };
    localStorage.setItem("acowork.conversationPins", JSON.stringify(written));

    vi.resetModules();
    const booted = await import("./layoutStore");
    expect(booted.useLayoutStore.getState().conversationPins).toEqual(written);
  });
});