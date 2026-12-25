/**
 * The block read resolves a batch of `instance|session|round` refs against the
 * Runtime's round read through the reverse proxy (ADR-106 D4 / ADR-135 §9.5).
 *
 * Two things this pins, because both used to be the gateway's job:
 * - one request per execution session, never one per round;
 * - the round wire maps onto the block status the surfaces render — a hole is
 *   `not_found`, a round whose rows could not be read is `unreachable` (retry),
 *   a round that has not ended is `pending` (the only re-readable status).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { fetchChatBlocks } from "./chatBlocks";

const INSTANCE = "9f1e2d3c-4b5a-4678-9a0b-c1d2e3f40516";
const SESSION = "20261102_101500_ab12";
const OTHER_SESSION = "20261102_102000_cd34";
const refOf = (session: string, round: string) => `${INSTANCE}|${session}|${round}`;

const ok = (body: unknown) =>
  ({ ok: true, status: 200, json: async () => body }) as unknown as Response;

describe("fetchChatBlocks", () => {
  const fetchMock = vi.fn();

  beforeEach(() => {
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("reads one session in one request and maps the rounds it answered", async () => {
    fetchMock.mockResolvedValue(
      ok({
        session_id: SESSION,
        rounds: [
          { round_id: "r:1", found: true, terminal: true, status: "completed", answer: { body: "done", ts: "t" } },
          { round_id: "r:2", found: true, terminal: false, status: "in_progress" },
          { round_id: "r:3", found: false },
        ],
      }),
    );

    const entries = await fetchChatBlocks([
      refOf(SESSION, "r:1"),
      refOf(SESSION, "r:2"),
      refOf(SESSION, "r:3"),
    ]);

    expect(fetchMock).toHaveBeenCalledTimes(1);
    const url = String(fetchMock.mock.calls[0][0]);
    expect(url).toContain(`/api/agents/${INSTANCE}/sessions/${SESSION}/rounds`);
    expect(url).toContain("ids=r%3A1,r%3A2,r%3A3");
    expect(entries.map((e) => [e.ref, e.status])).toEqual([
      [refOf(SESSION, "r:1"), "ok"],
      [refOf(SESSION, "r:2"), "pending"],
      [refOf(SESSION, "r:3"), "not_found"],
    ]);
    expect(entries[0].projection?.answer?.body).toBe("done");
  });

  it("splits a window across sessions and calls each one once", async () => {
    fetchMock.mockImplementation(async (url: string) =>
      ok({
        session_id: url.includes(OTHER_SESSION) ? OTHER_SESSION : SESSION,
        rounds: [],
      }),
    );

    const entries = await fetchChatBlocks([
      refOf(SESSION, "r:1"),
      refOf(OTHER_SESSION, "r:9"),
      refOf(SESSION, "r:2"),
    ]);

    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(entries).toHaveLength(3);
    expect(entries.every((e) => e.status === "not_found")).toBe(true);
  });

  it("reports a round whose rows could not be read as retryable, not as a hole", async () => {
    fetchMock.mockResolvedValue(
      ok({ session_id: SESSION, rounds: [{ round_id: "r:1", found: false, error: "disk" }] }),
    );

    const [entry] = await fetchChatBlocks([refOf(SESSION, "r:1")]);

    expect(entry.status).toBe("unreachable");
    expect(entry.detail).toBe("disk");
  });

  it("reports every ref of a failed session read as unreachable", async () => {
    fetchMock.mockResolvedValue({ ok: false, status: 502, text: async () => "bad gateway" } as unknown as Response);

    const entries = await fetchChatBlocks([refOf(SESSION, "r:1"), refOf(SESSION, "r:2")]);

    expect(entries.map((e) => e.status)).toEqual(["unreachable", "unreachable"]);
    expect(entries[0].detail).toContain("502");
  });
});
