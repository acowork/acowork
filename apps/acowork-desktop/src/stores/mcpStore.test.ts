//! Unit tests for the per-server reconcile-pending spinner state on
//! `useMcpStore`. The flag is set by `toggleServer`, cleared by
//! `clearServerLoading` (idempotent), and rolled back by a failed PUT
//! so a stuck spinner cannot survive a network error.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { useMcpStore } from "./mcpStore";

const AGENT = "com.test.Agent";

describe("mcpStore perServerLoading", () => {
  beforeEach(() => {
    // Reset the slice under test; other fields keep their defaults.
    useMcpStore.setState({
      activeServers: {},
      unavailableServers: {},
      activationLoading: {},
      perServerLoading: {},
      error: null,
    } as never);
    vi.restoreAllMocks();
  });

  it("toggleServer clears reconcile-pending when the server is not ensuring", async () => {
    // HTTP / hosted MCP ack with empty `ensuring` — no watchEnsure will
    // clear the spinner, so setActiveServers must drop it itself.
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve({
          ok: true,
          status: 200,
          json: () =>
            Promise.resolve({ active_servers: ["pm"], ensuring: [] }),
        }),
      ),
    );

    await useMcpStore.getState().toggleServer(AGENT, "pm");

    expect(
      useMcpStore.getState().perServerLoading[AGENT]?.["pm"],
    ).toBe(false);
    expect(useMcpStore.getState().activeServers[AGENT]).toEqual(["pm"]);
  });

  it("toggleServer keeps reconcile-pending while ensure is in flight", async () => {
    // `ensuring` means watchEnsure owns the spinner lifecycle — do not
    // clear on PUT ack. First ensure poll returns usable so no interval
    // is left behind for other tests.
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) => {
        if (String(url).includes("/mcp-ensure/")) {
          return Promise.resolve({
            ok: true,
            status: 200,
            json: () => Promise.resolve({ state: "usable" }),
          });
        }
        return Promise.resolve({
          ok: true,
          status: 200,
          json: () =>
            Promise.resolve({
              active_servers: ["playwright"],
              ensuring: ["playwright"],
            }),
        });
      }),
    );

    await useMcpStore.getState().toggleServer(AGENT, "playwright");

    expect(
      useMcpStore.getState().perServerLoading[AGENT]?.["playwright"],
    ).toBe(true);
  });

  it("clearServerLoading drops the flag and is idempotent", () => {
    useMcpStore.setState((s) => ({
      perServerLoading: {
        ...s.perServerLoading,
        [AGENT]: { pm: true },
      },
    }));

    useMcpStore.getState().clearServerLoading(AGENT, "pm");
    expect(
      useMcpStore.getState().perServerLoading[AGENT]?.["pm"],
    ).toBe(false);

    // Second call is a no-op — does not produce a fresh state object.
    const before = useMcpStore.getState();
    useMcpStore.getState().clearServerLoading(AGENT, "pm");
    const after = useMcpStore.getState();
    expect(after).toBe(before);
  });

  it("clearServerLoading on a non-pending server is a no-op", () => {
    useMcpStore.setState((s) => ({
      perServerLoading: {
        ...s.perServerLoading,
        [AGENT]: { other: true },
      },
    }));
    const before = useMcpStore.getState();

    useMcpStore.getState().clearServerLoading(AGENT, "pm");

    expect(useMcpStore.getState()).toBe(before);
  });

  it("watchEnsure springs the switch back when the very first poll is failed", async () => {
    // Cheap failures (missing command, no install spec) finish before the
    // 2s timer is ever created. The Runtime has already removed the server
    // from active_names at that point, so the local list must be reloaded
    // there too — otherwise the Switch keeps showing "on" for a server the
    // Runtime gave up on.
    useMcpStore.setState((s) => ({
      activeServers: { ...s.activeServers, [AGENT]: ["chrome-devtools"] },
    }));

    const fetchMock = vi.fn((url: string) => {
      if (String(url).includes("/mcp-ensure/")) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: () => Promise.resolve({ state: "failed", error: "no install spec" }),
        });
      }
      // loadActiveServers → /tools: the failed server is gone.
      return Promise.resolve({
        ok: true,
        status: 200,
        json: () => Promise.resolve({ mcp_servers: [] }),
      });
    });
    vi.stubGlobal("fetch", fetchMock);

    await useMcpStore.getState().watchEnsure(AGENT, "chrome-devtools");

    expect(useMcpStore.getState().activeServers[AGENT]).toEqual([]);
    // No timer was left behind (a watcher on a terminal state would poll
    // forever).
    expect(
      fetchMock.mock.calls.filter((c) => String(c[0]).includes("/mcp-ensure/")).length,
    ).toBe(1);
  });

  it("PUT failure rolls back both activeServers and perServerLoading", async () => {
    useMcpStore.setState((s) => ({
      activeServers: { ...s.activeServers, [AGENT]: ["seed"] },
    }));

    // 500 → server-side rejection.
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve({
          ok: false,
          status: 500,
          json: () => Promise.resolve({ error: "boom" }),
        }),
      ),
    );

    await useMcpStore.getState().toggleServer(AGENT, "pm");

    // Active list rolled back to the pre-toggle snapshot.
    expect(useMcpStore.getState().activeServers[AGENT]).toEqual(["seed"]);
    // And the spinner flag for this toggle was cleared so the UI does
    // not look stuck on a request that never even reached the reconcile
    // phase.
    expect(
      useMcpStore.getState().perServerLoading[AGENT]?.["pm"],
    ).toBe(false);
    expect(useMcpStore.getState().error).toBe("boom");
  });
});

// ── Identity-preserving writes (AGENTS.md) ───────────────────────────────
//
// `perServerLoading` is a two-level map, and it used to be rebuilt through both
// levels on every toggle — including the toggle that re-marked a server that
// was already reconcile-pending. Subscribers select `perServerLoading`, so the
// slice identity is the whole contract: the second write must keep it.

describe("mcpStore perServerLoading identity", () => {
  it("re-marking a server that is already reconcile-pending keeps the slice identity", async () => {
    // Keep the flag alive across toggles via `ensuring` (ensure owns clear).
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) => {
        if (String(url).includes("/mcp-ensure/")) {
          return Promise.resolve({
            ok: true,
            status: 200,
            json: () => Promise.resolve({ state: "usable" }),
          });
        }
        return Promise.resolve({
          ok: true,
          status: 200,
          json: () =>
            Promise.resolve({
              active_servers: ["pm"],
              ensuring: ["pm"],
            }),
        });
      }),
    );

    await useMcpStore.getState().toggleServer(AGENT, "pm");
    const before = useMcpStore.getState().perServerLoading;
    expect(before[AGENT]?.["pm"]).toBe(true);

    // Second toggle flips `activeServers` (a real change, so the store does
    // notify) but the flag it re-marks is already true.
    await useMcpStore.getState().toggleServer(AGENT, "pm");

    const after = useMcpStore.getState().perServerLoading;
    expect(after).toBe(before);
    expect(after[AGENT]).toBe(before[AGENT]);
  });
});

//! Intent vs. availability: `active_names` records what the user chose, and an
//! app being disabled only removes the server from what this machine can reach.
//! The two must reach the panel separately — the reported bug was a disabled
//! doc app turning every toggle on an agent into "unknown MCP server names",
//! with no card left to un-tick.
describe("mcpStore intent vs availability", () => {
  beforeEach(() => {
    useMcpStore.setState({
      activeServers: {},
      unavailableServers: {},
      activationLoading: {},
      perServerLoading: {},
      error: null,
    } as never);
    vi.restoreAllMocks();
  });

  it("keeps an unreachable choice and reports it separately", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve({
          ok: true,
          status: 200,
          json: () =>
            Promise.resolve({
              active_servers: ["doc", "workflow"],
              unavailable_servers: ["doc"],
              ensuring: [],
            }),
        }),
      ),
    );

    await useMcpStore.getState().setActiveServers(AGENT, ["doc", "workflow"]);

    expect(useMcpStore.getState().activeServers[AGENT]).toEqual([
      "doc",
      "workflow",
    ]);
    expect(useMcpStore.getState().unavailableServers[AGENT]).toEqual(["doc"]);
  });

  it("trusts the server's list over the echoed request", async () => {
    // The server is the authority on what got recorded; replaying our own
    // request would resend a name it already resolved away, forever.
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve({
          ok: true,
          status: 200,
          json: () =>
            Promise.resolve({
              active_servers: ["workflow"],
              unavailable_servers: [],
              ensuring: [],
            }),
        }),
      ),
    );

    await useMcpStore.getState().setActiveServers(AGENT, ["doc", "workflow"]);

    expect(useMcpStore.getState().activeServers[AGENT]).toEqual(["workflow"]);
  });

  it("puts the rejected names in the error message", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve({
          ok: false,
          status: 400,
          json: () =>
            Promise.resolve({
              error: "unknown MCP server names (not in catalog+local)",
              unknown: ["workfow"],
            }),
        }),
      ),
    );

    await useMcpStore.getState().setActiveServers(AGENT, ["workfow"]);

    const message = useMcpStore.getState().error ?? "";
    expect(message).toContain("unknown MCP server names");
    expect(message).toContain("workfow");
  });

  it("loads the unavailable set from the /tools round-trip", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve({
          ok: true,
          status: 200,
          json: () =>
            Promise.resolve({
              mcp_servers: ["doc", "workflow"],
              unavailable_servers: ["doc"],
            }),
        }),
      ),
    );

    await useMcpStore.getState().loadActiveServers(AGENT);

    expect(useMcpStore.getState().activeServers[AGENT]).toEqual(["doc", "workflow"]);
    expect(useMcpStore.getState().unavailableServers[AGENT]).toEqual(["doc"]);
  });
});
