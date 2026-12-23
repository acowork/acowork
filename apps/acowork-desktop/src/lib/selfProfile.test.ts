/**
 * A self-write must refresh the session record, not just the settings page.
 *
 * The report: renaming yourself in Settings → My Profile never reached the
 * account row at the bottom of the sidebar; only restarting the desktop app
 * showed the new name.
 *
 * The cause: the sidebar renders `account?.display_name ?? profile.displayName`
 * — the `/api/auth/me` snapshot first. `updateSelfProfile` wrote the backend and
 * returned the new record, but the new record only ever landed in the local
 * profile store and the settings page's own state. `useAuthStore.account` was
 * still the boot-time copy, so the first branch kept winning forever.
 *
 * The contract: a successful self-write mirrors the fresh account into the
 * session store, so every identity surface updates without a round-trip and
 * without a restart — including the onboarding wizard, which writes through
 * this same function.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";

vi.mock("../lib/config", () => ({ getGatewayUrl: () => "http://gw.test" }));
vi.mock("../lib/logger", () => ({
  log: { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
}));

import { updateSelfProfile } from "./selfProfile";
import { useAuthStore } from "../stores/authStore";
import type { UserAccount } from "./types";

const me: UserAccount = {
  user_id: "u-1",
  username: "nicholas",
  display_name: "Old Name",
  role: "admin",
  language: "en",
  timezone: "UTC",
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

const renamed: UserAccount = { ...me, display_name: "New Name", updated_at: "2026-01-02T00:00:00Z" };

function json(body: unknown, status = 200): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
  } as unknown as Response;
}

beforeEach(() => {
  useAuthStore.setState({ account: me, accessToken: "tok" });
  globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
    const url = typeof input === "string" ? input : input.toString();
    if (url.includes("/api/auth/me")) return json(me);
    if (url.includes("/api/users/u-1")) return json(renamed);
    throw new Error(`unexpected fetch: ${url}`);
  }) as unknown as typeof fetch;
});

describe("updateSelfProfile", () => {
  it("returns the stored record", async () => {
    const profile = await updateSelfProfile({ display_name: "New Name" });
    expect(profile.display_name).toBe("New Name");
  });

  it("mirrors the new name into the session account (no restart needed)", async () => {
    await updateSelfProfile({ display_name: "New Name" });
    // This is what the sidebar's account row reads first.
    expect(useAuthStore.getState().account?.display_name).toBe("New Name");
  });

  it("does not touch the session on a failed write", async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.includes("/api/auth/me")) return json(me);
      return json({ error: "forbidden" }, 403);
    }) as unknown as typeof fetch;

    await expect(updateSelfProfile({ role: "user" })).rejects.toThrow();
    expect(useAuthStore.getState().account?.display_name).toBe("Old Name");
  });

  it("never overwrites the session with another account's record", async () => {
    useAuthStore.setState({ account: { ...me, user_id: "u-other" } });
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.includes("/api/auth/me")) return json(me);
      if (url.includes("/api/users/u-1")) return json(renamed);
      throw new Error(`unexpected fetch: ${url}`);
    }) as unknown as typeof fetch;

    await updateSelfProfile({ display_name: "New Name" });
    expect(useAuthStore.getState().account?.user_id).toBe("u-other");
  });
});
