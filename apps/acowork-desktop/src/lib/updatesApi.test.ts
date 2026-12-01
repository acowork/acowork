/**
 * `updatesApi` — the only things this module decides are the URL and the shape.
 * Every verdict belongs to the Gateway (machine / node rows) or to the Tauri
 * updater (the Desktop row), so the tests assert that no comparison is invented
 * here: a bad answer must not be reported as "current".
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  checkDesktopUpdate,
  fetchUpdates,
  outdatedNodeIds,
  type UpdatesSnapshot,
} from "./updatesApi";

const SNAPSHOT: UpdatesSnapshot = {
  target: "0.2.0",
  channel: "stable",
  target_prerelease: false,
  gateway: { version: "0.1.1", update_available: true },
  nodes: [
    { node_id: "n-old", online: true, version: "0.1.0", update_available: true },
    { node_id: "n-new", online: true, version: "0.2.0", update_available: false },
  ],
  checked_at: "2026-12-01T00:00:00Z",
};

function mockFetch(payload: unknown, ok = true) {
  const calls: string[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      calls.push(url);
      return { ok, status: ok ? 200 : 503, json: async () => payload } as unknown as Response;
    }),
  );
  return calls;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("fetchUpdates", () => {
  it("reads the snapshot the Gateway computed", async () => {
    const calls = mockFetch(SNAPSHOT);
    const snapshot = await fetchUpdates("http://127.0.0.1:19876");
    expect(calls).toEqual(["http://127.0.0.1:19876/api/updates"]);
    expect(snapshot.gateway.update_available).toBe(true);
  });

  it("rejects a 200 that is not a snapshot (a stub's `[]`)", async () => {
    // Without this guard the panel renders `undefined.update_available`.
    mockFetch([]);
    await expect(fetchUpdates("http://127.0.0.1:19876")).rejects.toThrow("malformed");
  });

  it("throws on a non-2xx answer instead of reporting 'current'", async () => {
    mockFetch({}, false);
    await expect(fetchUpdates("http://127.0.0.1:19876")).rejects.toThrow("HTTP 503");
  });
});

describe("outdatedNodeIds", () => {
  it("collects only the nodes the Gateway flagged", () => {
    expect([...outdatedNodeIds(SNAPSHOT)]).toEqual(["n-old"]);
  });

  it("flags nothing when the tab has no snapshot yet", () => {
    expect(outdatedNodeIds(null).size).toBe(0);
  });
});

describe("checkDesktopUpdate", () => {
  it("answers null where there is no Tauri host, never a guess", async () => {
    // vitest has no IPC bridge: the dynamic import of @tauri-apps/api/core
    // either throws or the invoke rejects. Either way the row stays hidden
    // instead of claiming the Desktop is current.
    expect(await checkDesktopUpdate()).toBeNull();
  });
});
