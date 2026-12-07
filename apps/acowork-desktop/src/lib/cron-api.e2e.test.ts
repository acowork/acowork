/**
 * Live-Gateway contract test for `lib/cron-api.ts`.
 *
 * This is the "前后端" half of `dev/e2e/cron_e2e.py`: the Python half boots an
 * isolated Gateway and proves the scheduler fires; this half drives the SAME
 * TypeScript module the Schedules page uses, so path / method / body / response
 * shape are checked against the real handler rather than a hand-written mock.
 *
 * Skipped unless `E2E_GATEWAY_URL` is set (CI has no booted instance):
 *
 *   python dev/e2e/cron_e2e.py --llm
 *
 * which boots the Gateway and runs this file with the env already exported.
 */
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

const BASE = process.env.E2E_GATEWAY_URL ?? "";
const AGENT = process.env.E2E_AGENT_ID ?? "";

vi.mock("./config", () => ({
  getGatewayUrl: () => process.env.E2E_GATEWAY_URL ?? "",
}));

const { createCron, deleteCron, listCrons, updateCron } = await import("./cron-api");

const live = BASE && AGENT;

/**
 * Stand-in for `lib/authFetch` (which patches `window.fetch` in the app):
 * ADR-114 means the account system is always on, so a live call without a
 * bearer token is a 401. The Python harness logs in and exports the token.
 */
const token = process.env.E2E_TOKEN ?? "";
if (token) {
  const inner = globalThis.fetch;
  globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
    const headers = new Headers(init?.headers);
    headers.set("Authorization", `Bearer ${token}`);
    return inner(input, { ...init, headers });
  }) as typeof fetch;
}

describe.skipIf(!live)("cron-api against a live Gateway", () => {
  // Far-future schedule: this file must never fire during the run.
  const schedule = "0 9 1 1 *";
  const message = "e2e: 前端客户端写入的任务说明";
  let id = "";

  beforeAll(() => {
    expect(BASE).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);
  });

  afterAll(async () => {
    if (id) await deleteCron(AGENT, id).catch(() => undefined);
  });

  it("creates an entry and gets the full shape back", async () => {
    const entry = await createCron(AGENT, {
      schedule,
      action: "cron_trigger",
      params: { message },
      timezone: "local",
    });
    id = entry.id;
    expect(entry.id).toBeTruthy();
    expect(entry.schedule).toBe(schedule);
    expect(entry.action).toBe("cron_trigger");
    expect(entry.enabled).toBe(true);
    expect(entry.run_count).toBe(0);
    expect(entry.last_run_at).toBe(null);
    expect(typeof entry.next_run_at).toBe("string");
    // The instruction is the whole point of the entry — it must round-trip.
    expect((entry.params as { message?: string }).message).toBe(message);
  });

  it("lists it back", async () => {
    const rows = await listCrons(AGENT);
    expect(rows.some((r) => r.id === id)).toBe(true);
  });

  it("pauses it (PATCH), and a paused entry reports no next run", async () => {
    const patched = await updateCron(AGENT, id, { enabled: false });
    expect(patched.enabled).toBe(false);
    expect(patched.next_run_at).toBe(null);
  });

  it("deletes it", async () => {
    await deleteCron(AGENT, id);
    const rows = await listCrons(AGENT);
    expect(rows.some((r) => r.id === id)).toBe(false);
    id = "";
  });

  it("surfaces a server error as CronApiError", async () => {
    await expect(updateCron(AGENT, "no-such-id", { enabled: false })).rejects.toMatchObject({
      name: "CronApiError",
      status: 404,
    });
  });
});